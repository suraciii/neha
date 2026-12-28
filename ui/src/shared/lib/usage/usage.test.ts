import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import type { UsageSummaryResult } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  computeAwakeSeconds,
  computeDrainingReason,
  formatComputeDuration,
  formatCostCoverage,
  formatCredits,
  formatCreditsHourlyRate,
  formatCreditsPer1k,
  formatCreditsRemaining,
  formatDeploymentModelRate,
  formatHourlyRate,
  formatMicroUsd,
  formatMixedCost,
  formatModelRate,
  formatRunCost,
  formatSignedCredits,
  formatSignedMicroUsd,
  formatUsdRate,
  hasUsage,
  milliCreditsToInput,
  modelProviderId,
  modelSourceLabels,
  parseCatalogCreditsPerUsd,
  parseCreditsInputToMilli,
  pricingIsFree,
  scaleMicroUsdToMilliCredits,
  usageEntityNames,
  usageFrom,
} from "./usage";

afterEach(() => setLocale("en-US"));

type ModelRow = UsageSummaryResult["by_model"][number];

function modelRow(overrides: Partial<ModelRow> & { provider_id?: string } = {}): ModelRow {
  return {
    provider_scope: "space",
    provider_name: "Space",
    model_name: "gpt-5",
    calls: 1,
    usage: {
      uncached_input: 0,
      cache_read: 0,
      cache_write: 0,
      output: 0,
      reasoning: 0,
      web_search_requests: 0,
    },
    cost_micro_usd: 1_000_000,
    cache_savings_micro_usd: 0,
    unpriced_calls: 0,
    ...overrides,
  };
}

describe("formatHourlyRate", () => {
  it("renders a two-decimal hourly rate", () => {
    expect(formatHourlyRate(60_000, "en-US")).toBe("$0.06/hr");
    expect(formatHourlyRate(1_500_000, "en-US")).toBe("$1.50/hr");
  });

  it("keeps up to four decimals for a sub-cent rate", () => {
    expect(formatHourlyRate(5_000, "en-US")).toBe("$0.005/hr");
    expect(formatHourlyRate(100, "en-US")).toBe("$0.0001/hr");
  });

  it("names the unit in Chinese", () => {
    expect(formatHourlyRate(60_000, "zh-CN")).toBe("$0.06/小时");
    expect(formatHourlyRate(0, "zh-CN")).toBe("$0.00/小时");
  });

  it("does not round a chargeable rate down to free", () => {
    expect(formatHourlyRate(1, "en-US")).toBe("<$0.0001/hr");
    expect(formatHourlyRate(0, "en-US")).toBe("$0.00/hr");
  });
});

describe("formatUsdRate", () => {
  it("keeps configured per-unit rates in USD in both languages", () => {
    expect(formatUsdRate(500_000)).toBe("$0.50");
    expect(formatUsdRate(1_500_000)).toBe("$1.50");
    expect(formatUsdRate(5_000)).toBe("$0.005");
    expect(formatUsdRate(100)).toBe("$0.0001");
    expect(formatUsdRate(1)).toBe("<$0.0001");
    expect(formatUsdRate(0)).toBe("$0.00");
    flush(() => setLocale("zh-CN"));
    expect(formatUsdRate(500_000)).toBe("$0.50");
    expect(formatUsdRate(0)).toBe("$0.00");
  });
});

describe("formatMicroUsd", () => {
  it("keeps dollar precision and bounds in English", () => {
    expect(formatMicroUsd(0)).toBe("$0.00");
    expect(formatMicroUsd(-5)).toBe("$0.00");
    expect(formatMicroUsd(Number.NaN)).toBe("$0.00");
    expect(formatMicroUsd(1)).toBe("<$0.0001");
    expect(formatMicroUsd(99)).toBe("<$0.0001");
    expect(formatMicroUsd(100)).toBe("$0.0001");
    expect(formatMicroUsd(5_000)).toBe("$0.0050");
    expect(formatMicroUsd(9_900)).toBe("$0.0099");
    expect(formatMicroUsd(10_000)).toBe("$0.01");
    expect(formatMicroUsd(2_500_000)).toBe("$2.50");
  });

  it("shows the reference yuan estimate in Chinese without hiding a chargeable amount as zero", () => {
    flush(() => setLocale("zh-CN"));
    expect(formatMicroUsd(0)).toBe("约 ¥0.00");
    expect(formatMicroUsd(-5)).toBe("约 ¥0.00");
    expect(formatMicroUsd(Number.NaN)).toBe("约 ¥0.00");
    expect(formatMicroUsd(1)).toBe("<¥0.01");
    expect(formatMicroUsd(1_000)).toBe("<¥0.01");
    expect(formatMicroUsd(1_388)).toBe("<¥0.01");
    expect(formatMicroUsd(1_389)).toBe("约 ¥0.01");
    expect(formatMicroUsd(10_000)).toBe("约 ¥0.07");
    expect(formatMicroUsd(1_000_000)).toBe("约 ¥7.20");
    expect(formatMicroUsd(2_500_000)).toBe("约 ¥18.00");
  });
});

describe("formatComputeDuration", () => {
  it("uses hours and minutes for a long runtime", () => {
    expect(formatComputeDuration(45_300)).toBe("12h 35m");
    expect(formatComputeDuration(4_500)).toBe("1h 15m");
    expect(formatComputeDuration(7_200)).toBe("2h");
  });

  it("uses minutes below an hour", () => {
    expect(formatComputeDuration(60)).toBe("1m");
    expect(formatComputeDuration(3_599)).toBe("59m");
  });

  it("says no time for an empty session and less than a minute for a slice", () => {
    expect(formatComputeDuration(0)).toBe("0m");
    expect(formatComputeDuration(59)).toBe("<1m");
  });
});

describe("computeAwakeSeconds", () => {
  it("reads the awake start the runtime reports", () => {
    const now = Date.parse("2026-12-10T10:14:30Z");
    expect(computeAwakeSeconds({ awake_since: "2026-12-10T10:00:00Z" }, now)).toBe(870);
  });

  it("returns null when the field is absent or malformed", () => {
    expect(computeAwakeSeconds({}, Date.now())).toBeNull();
    expect(computeAwakeSeconds({ awake_since: "not a timestamp" }, Date.now())).toBeNull();
    expect(computeAwakeSeconds({ awake_since: 42 }, Date.now())).toBeNull();
    expect(computeAwakeSeconds(null, Date.now())).toBeNull();
  });
});

describe("computeDrainingReason", () => {
  it("reads a draining reason and ignores an empty one", () => {
    expect(computeDrainingReason({ draining_reason: "Space credit exhausted" })).toBe(
      "Space credit exhausted",
    );
    expect(computeDrainingReason({ draining_reason: "  " })).toBeNull();
    expect(computeDrainingReason({})).toBeNull();
    expect(computeDrainingReason(undefined)).toBeNull();
  });
});

describe("cost coverage", () => {
  it("never presents an entirely unpriced total as $0.00", () => {
    expect(formatCostCoverage(0, 3, 3)).toBe("Unknown");
    expect(formatCostCoverage(0, 3, 3)).not.toContain("$0.00");
    expect(formatRunCost(0, 2)).toBe("Unknown");
  });

  it("marks a partly unpriced total with a plus suffix", () => {
    expect(formatCostCoverage(2_500_000, 1, 3)).toBe("$2.50+");
    expect(formatRunCost(2_500_000, 1)).toBe("$2.50+");
  });

  it("keeps a fully priced total exact", () => {
    expect(formatCostCoverage(2_500_000, 0, 3)).toBe("$2.50");
    expect(formatRunCost(2_500_000, 0)).toBe("$2.50");
    expect(formatCostCoverage(1, 0, 1)).toBe("<$0.0001");
    expect(formatCostCoverage(100, 0, 1)).toBe("$0.0001");
  });

  it("translates the unknown label", () => {
    flush(() => setLocale("zh-CN"));
    expect(formatCostCoverage(0, 1, 1)).toBe("未知");
  });

  it("keeps the unknown label and plus suffix with the Chinese yuan estimate", () => {
    flush(() => setLocale("zh-CN"));
    expect(formatCostCoverage(0, 3, 3)).toBe("未知");
    expect(formatRunCost(0, 2)).toBe("未知");
    expect(formatCostCoverage(2_500_000, 1, 3)).toBe("约 ¥18.00+");
    expect(formatRunCost(2_500_000, 1)).toBe("约 ¥18.00+");
    expect(formatCostCoverage(2_500_000, 0, 3)).toBe("约 ¥18.00");
    expect(formatRunCost(2_500_000, 0)).toBe("约 ¥18.00");
    expect(formatCostCoverage(0, 0, 1)).toBe("约 ¥0.00");
    expect(formatCostCoverage(1, 0, 1)).toBe("<¥0.01");
    expect(formatCostCoverage(100, 1, 1)).toBe("<¥0.01+");
  });
});

describe("formatSignedMicroUsd", () => {
  it("signs dollar deltas", () => {
    expect(formatSignedMicroUsd(2_500_000)).toBe("+$2.50");
    expect(formatSignedMicroUsd(-2_500_000)).toBe("-$2.50");
    expect(formatSignedMicroUsd(0)).toBe("+$0.00");
    expect(formatSignedMicroUsd(1)).toBe("+<$0.0001");
    expect(formatSignedMicroUsd(-1)).toBe("-<$0.0001");
  });

  it("signs Chinese yuan estimate deltas", () => {
    flush(() => setLocale("zh-CN"));
    expect(formatSignedMicroUsd(2_500_000)).toBe("约 +¥18.00");
    expect(formatSignedMicroUsd(-2_500_000)).toBe("约 -¥18.00");
    expect(formatSignedMicroUsd(0)).toBe("约 +¥0.00");
    expect(formatSignedMicroUsd(1)).toBe("+<¥0.01");
    expect(formatSignedMicroUsd(-1)).toBe("-<¥0.01");
  });
});

describe("configured rates", () => {
  it("keeps hourly and per-million Model rates in USD in both languages", () => {
    const pricing = { input: 3_000_000, output: 15_000_000 };
    expect(formatModelRate(pricing)).toBe("$3.00 / $15.00");
    flush(() => setLocale("zh-CN"));
    expect(formatModelRate(pricing)).toBe("$3.00 / $15.00");
    expect(formatHourlyRate(60_000)).toBe("$0.06/小时");
  });

  it("names an audio-minute rate instead of showing a free token pair", () => {
    const whisper = { input: 0, output: 0, audio_input_per_minute: 6_000 };
    expect(formatModelRate(whisper)).toBe("$0.006/min");
    expect(formatModelRate({ ...whisper, input: 3_000_000, output: 15_000_000 })).toBe(
      "$3.00 / $15.00 · $0.006/min",
    );
    expect(formatModelRate({ input: 0, output: 0, audio_input_per_minute: 0 })).toBe("$0");
  });

  it("names a per-character speech synthesis rate", () => {
    const tts = { input: 0, output: 0, tts_per_million_chars: 15_000_000 };
    expect(formatModelRate(tts)).toBe("$15.00/1M chars");
    expect(formatModelRate({ ...tts, input: 3_000_000, output: 15_000_000 })).toBe(
      "$3.00 / $15.00 · $15.00/1M chars",
    );
    expect(formatModelRate({ input: 0, output: 0, tts_per_million_chars: 0 })).toBe("$0");
  });

  it("counts a web search rate as priced and names its unit", () => {
    const search = { input: 0, output: 0, web_search_per_1k: 750_000 };
    expect(pricingIsFree(search)).toBe(false);
    expect(formatModelRate(search)).toBe("$0.75/1k searches");
    expect(
      formatModelRate({ input: 3_000_000, output: 15_000_000, web_search_per_1k: 10_000_000 }),
    ).toBe("$3.00 / $15.00 · $10.00/1k searches");
    expect(pricingIsFree({ input: 0, output: 0, web_search_per_1k: 0 })).toBe(true);
    expect(formatModelRate({ input: 0, output: 0, web_search_per_1k: 0 })).toBe("$0");
  });

  it("checks context_over_200k rates in pricingIsFree for Rust parity", () => {
    expect(
      pricingIsFree({
        input: 0,
        output: 0,
        context_over_200k: { input: 6_000_000, output: 0 },
      }),
    ).toBe(false);
    expect(
      pricingIsFree({
        input: 0,
        output: 0,
        context_over_200k: { input: 0, output: 15_000_000 },
      }),
    ).toBe(false);
    expect(
      pricingIsFree({
        input: 0,
        output: 0,
        context_over_200k: { input: 0, output: 0, cache_read: 500_000 },
      }),
    ).toBe(false);
    expect(
      pricingIsFree({
        input: 0,
        output: 0,
        context_over_200k: { input: 0, output: 0, cache_write: 500_000 },
      }),
    ).toBe(false);
    expect(
      pricingIsFree({
        input: 0,
        output: 0,
        context_over_200k: { input: 0, output: 0, cache_read: 0, cache_write: 0 },
      }),
    ).toBe(true);
  });
});

describe("provider identity", () => {
  it("reads the Provider id newer Spaces attach and yields null when absent", () => {
    expect(modelProviderId(modelRow({ provider_id: "provider-east" }))).toBe("provider-east");
    expect(modelProviderId(modelRow({ provider_id: "  " }))).toBeNull();
    expect(modelProviderId(modelRow())).toBeNull();
  });

  it("keeps an absent id on its own row and widens only the tails that collide", () => {
    const rows = [null, "east-xyz1", "west-xyz1", "solo-0001"].map((id) => ({
      name: "Computer",
      id,
    }));
    expect(usageEntityNames(rows)).toEqual([
      "Computer",
      "Computer · ast-xyz1",
      "Computer · est-xyz1",
      "Computer · 0001",
    ]);
  });

  it("keeps the Provider snapshot hidden when the scope already separates rows", () => {
    const labels = modelSourceLabels([
      modelRow({ provider_scope: "space", provider_name: "https://east.example/v1" }),
      modelRow({ provider_scope: "personal", provider_name: "https://west.example/v1" }),
    ]);
    expect(labels).toEqual([null, null]);
  });

  it("shows the snapshot name only when one scope repeats the Model name", () => {
    const labels = modelSourceLabels([
      modelRow({ provider_name: "https://east.example/v1", provider_id: "provider-east-0001" }),
      modelRow({ provider_name: "https://west.example/v1", provider_id: "provider-west-0002" }),
    ]);
    expect(labels).toEqual(["east.example", "west.example"]);
  });

  it("adds a short id tail only when the snapshot name repeats too", () => {
    const labels = modelSourceLabels([
      modelRow({ provider_name: "OpenAI", provider_id: "provider-east-1a2b" }),
      modelRow({ provider_name: "OpenAI", provider_id: "provider-west-9c8d" }),
    ]);
    expect(labels).toEqual(["OpenAI · 1a2b", "OpenAI · 9c8d"]);
  });

  it("distinguishes a live Provider from historical sources without displaying old credentials", () => {
    const labels = modelSourceLabels([
      modelRow({ provider_name: "https://person:password@intranet:4000/path?key=private" }),
      modelRow({ provider_name: "intranet:4000", provider_id: "provider-9000" }),
      modelRow({ provider_name: "intranet:4000/v1" }),
    ]);
    expect(labels).toEqual(["intranet:4000 (1)", "intranet:4000 · 9000", "intranet:4000 (2)"]);
  });
});

describe("web search requests in Usage", () => {
  it("reads a legacy Usage as zero web search requests", () => {
    const parsed = usageFrom({
      uncached_input: 0,
      cache_read: 0,
      cache_write: 0,
      output: 0,
      reasoning: 0,
    });
    expect(parsed?.web_search_requests).toBe(0);
    expect(hasUsage(parsed)).toBe(false);
  });

  it("keeps a reported request count and counts it as usage on its own", () => {
    const parsed = usageFrom({
      uncached_input: 0,
      cache_read: 0,
      cache_write: 0,
      output: 0,
      reasoning: 0,
      web_search_requests: 2,
    });
    expect(parsed?.web_search_requests).toBe(2);
    expect(hasUsage(parsed)).toBe(true);
  });
});

describe("currency-free Credits formatting and parsing", () => {
  it("formats Credits cleanly in English and Chinese with zero currency conversion", () => {
    expect(formatCredits(0, "en-US")).toBe("0 credits");
    expect(formatCredits(1_000, "en-US")).toBe("1 credit");
    expect(formatCredits(500, "en-US")).toBe("< 1 credit");
    expect(formatCredits(1_500, "en-US")).toBe("2 credits");
    expect(formatCredits(10_000_000, "en-US")).toBe("10,000 credits");
    expect(formatCredits(1, "en-US")).toBe("< 1 credit");
    expect(formatCreditsRemaining(1, "en-US")).toBe("< 1 credit");
    expect(formatSignedCredits(10_000_000, "en-US")).toBe("+10,000 credits");
    expect(formatSignedCredits(-2_500_000, "en-US")).toBe("-2,500 credits");
    expect(formatCreditsHourlyRate(60_000, "en-US")).toBe("60 credits/hr");
    expect(formatCreditsPer1k(500_000, "en-US")).toBe("500 credits");

    expect(formatCredits(10_000_000, "zh-CN")).toBe("10,000 积分");
    expect(formatCredits(1, "zh-CN")).toBe("< 1 积分");
    expect(formatSignedCredits(10_000_000, "zh-CN")).toBe("+10,000 积分");
    expect(formatCreditsHourlyRate(60_000, "zh-CN")).toBe("60 积分 / 小时");
    expect(formatCreditsPer1k(500_000, "zh-CN")).toBe("500 积分");
    expect(formatCredits(10_000_000, "zh-CN")).not.toContain("¥");
    expect(formatCredits(10_000_000, "zh-CN")).not.toContain("$");
  });

  it("formats Deployment Model rates in Credits and never sums Credits with BYOK USD", () => {
    const pricing = { input: 3_000_000, output: 15_000_000 };
    expect(formatDeploymentModelRate(pricing, "en-US")).toBe("3,000 / 15,000 credits");
    expect(formatDeploymentModelRate(pricing, "zh-CN")).toBe("3,000 / 15,000 积分");
    expect(formatDeploymentModelRate({ input: 0, output: 0 }, "en-US")).toBe("0 credits");
    expect(formatRunCost(2_500_000, 0, "deployment")).toBe("2,500 credits");
    expect(formatRunCost(2_500_000, 0, "space")).toBe("$2.50");
    expect(formatMixedCost(2_500_000, 1_500_000, 0, 2, false)).toBe("2,500 credits · $1.50");
    expect(formatMixedCost(2_500_000, 0, 0, 1, true)).toBe("2,500 credits");
  });

  it("parses and round-trips Credits input up to 3 decimal places", () => {
    expect(parseCreditsInputToMilli("10000")).toBe(10_000_000);
    expect(parseCreditsInputToMilli("0.125")).toBe(125);
    expect(parseCreditsInputToMilli("0")).toBe(0);
    expect(parseCreditsInputToMilli("0.0001")).toBeNull();
    expect(parseCreditsInputToMilli("-5")).toBeNull();
    expect(milliCreditsToInput(10_000_000)).toBe("10000");
    expect(milliCreditsToInput(65_000)).toBe("65");
    expect(milliCreditsToInput(125)).toBe("0.125");
  });

  it("parses and scales USD Catalog reference rates by catalog_credits_per_usd", () => {
    expect(parseCatalogCreditsPerUsd("720")).toBe(720);
    expect(parseCatalogCreditsPerUsd("7,200")).toBe(7_200);
    expect(parseCatalogCreditsPerUsd("1")).toBe(1);
    expect(parseCatalogCreditsPerUsd("100000")).toBe(100_000);
    expect(parseCatalogCreditsPerUsd("0")).toBeNull();
    expect(parseCatalogCreditsPerUsd("100001")).toBeNull();
    expect(parseCatalogCreditsPerUsd("720.5")).toBeNull();

    expect(scaleMicroUsdToMilliCredits(1_000_000, 1_000)).toBe(1_000_000);
    expect(scaleMicroUsdToMilliCredits(1_000_000, 720)).toBe(720_000);
    expect(scaleMicroUsdToMilliCredits(3_000_000, 720)).toBe(2_160_000);
    expect(scaleMicroUsdToMilliCredits(15_000_000, 720)).toBe(10_800_000);
    expect(scaleMicroUsdToMilliCredits(750_000, 720)).toBe(540_000);
    expect(scaleMicroUsdToMilliCredits(0, 720)).toBe(0);
  });
});
