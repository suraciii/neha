import { describe, expect, it } from "vitest";

import type { CatalogVendor } from "@/shared/api";
import {
  CN_DIRECT_VENDOR_IDS,
  normalizeVendorTerm,
  POPULAR_VENDOR_LIMIT,
  POPULAR_VENDOR_ORDER,
  popularVendorLimit,
  popularVendorOrder,
  vendorAliases,
  vendorDisplayName,
  vendorDocUrl,
  vendorMatchedAlias,
  vendorMatchesQuery,
  ZH_POPULAR_VENDOR_LIMIT,
} from "./cnProviders";

function vendor(
  id: string,
  name: string,
  doc: string | null = null,
): Pick<CatalogVendor, "id" | "name" | "doc"> {
  return { id, name, doc };
}

describe("cnProviders", () => {
  it("lists only the verified domestic direct catalog ids", () => {
    expect([...CN_DIRECT_VENDOR_IDS]).toEqual([
      "deepseek",
      "alibaba-cn",
      "moonshotai-cn",
      "volcengine",
      "zhipuai",
      "siliconflow-cn",
      "minimax-cn",
      "stepfun",
      "tencent-tokenhub",
    ]);
    expect(new Set(CN_DIRECT_VENDOR_IDS).size).toBe(CN_DIRECT_VENDOR_IDS.length);
    expect(CN_DIRECT_VENDOR_IDS).not.toContain("baidu");
    expect(CN_DIRECT_VENDOR_IDS).not.toContain("qianfan");
  });

  it("keeps the English popular order while leading Chinese with domestic direct entries", () => {
    expect(popularVendorOrder("en-US")).toEqual([...POPULAR_VENDOR_ORDER]);
    expect(POPULAR_VENDOR_ORDER.slice(0, 6)).toEqual([
      "openai",
      "anthropic",
      "deepseek",
      "siliconflow",
      "alibaba",
      "moonshotai",
    ]);
    for (const id of ["alibaba", "moonshotai", "siliconflow", "minimax", "openrouter"]) {
      expect(POPULAR_VENDOR_ORDER).toContain(id);
    }

    const zh = popularVendorOrder("zh-CN");
    expect(zh.slice(0, CN_DIRECT_VENDOR_IDS.length)).toEqual([...CN_DIRECT_VENDOR_IDS]);
    for (const id of ["openai", "anthropic", "google", "alibaba", "moonshotai", "siliconflow"]) {
      expect(zh).toContain(id);
    }
    expect(new Set(zh).size).toBe(zh.length);
    expect(popularVendorLimit("en-US")).toBe(POPULAR_VENDOR_LIMIT);
    expect(popularVendorLimit("zh-CN")).toBe(ZH_POPULAR_VENDOR_LIMIT);
    expect(POPULAR_VENDOR_LIMIT).toBe(6);
    expect(ZH_POPULAR_VENDOR_LIMIT).toBeGreaterThan(POPULAR_VENDOR_LIMIT);
  });

  it("shows concise Chinese brand names in Chinese and the catalog names in English", () => {
    const cases: Array<[string, string, string, string]> = [
      ["deepseek", "DeepSeek", "DeepSeek", "DeepSeek"],
      ["alibaba-cn", "Alibaba (China)", "阿里云百炼", "Alibaba (China)"],
      ["moonshotai-cn", "Moonshot AI (China)", "Kimi", "Moonshot AI (China)"],
      ["volcengine", "Volcengine Ark", "火山方舟", "Volcengine Ark"],
      ["zhipuai", "Zhipu AI", "智谱", "Zhipu AI"],
      ["siliconflow-cn", "SiliconFlow (China)", "硅基流动", "SiliconFlow (China)"],
      ["minimax-cn", "MiniMax (minimax.cn)", "MiniMax", "MiniMax (minimax.cn)"],
      ["stepfun", "StepFun (China)", "阶跃星辰", "StepFun (China)"],
      ["tencent-tokenhub", "Tencent TokenHub", "腾讯云大模型", "Tencent TokenHub"],
    ];
    for (const [id, catalogName, chinese, english] of cases) {
      expect(vendorDisplayName(vendor(id, catalogName), "zh-CN"), id).toBe(chinese);
      expect(vendorDisplayName(vendor(id, catalogName), "en-US"), id).toBe(english);
    }
    expect(vendorDisplayName(vendor("unknown-vendor", "Unknown"), "zh-CN")).toBe("Unknown");
  });

  it("matches ids, English names, and Chinese brand aliases", () => {
    const cases: Array<[string, string, string[]]> = [
      ["deepseek", "DeepSeek", ["深度求索", "deepseek", "DEEP"]],
      [
        "alibaba-cn",
        "Alibaba (China)",
        ["阿里云百炼", "百炼", "通义", "通义千问", "千问", "qwen", "dashscope"],
      ],
      ["moonshotai-cn", "Moonshot AI (China)", ["Kimi", "月之暗面", "moonshotai-cn"]],
      ["volcengine", "Volcengine Ark", ["火山方舟", "火山", "豆包", "豆包大模型", "seed", "ark"]],
      ["zhipuai", "Zhipu AI", ["智谱", "智谱清言", "glm"]],
      ["siliconflow-cn", "SiliconFlow (China)", ["硅基流动", "siliconflow-cn"]],
      ["minimax-cn", "MiniMax (minimax.cn)", ["MiniMax", "海螺"]],
      ["stepfun", "StepFun (China)", ["阶跃", "阶跃星辰", "stepfun"]],
      [
        "tencent-tokenhub",
        "Tencent TokenHub",
        ["腾讯", "腾讯云", "腾讯云大模型", "混元", "hunyuan"],
      ],
    ];
    for (const [id, name, queries] of cases) {
      const entry = vendor(id, name);
      for (const query of queries) {
        expect(vendorMatchesQuery(entry, query, "zh-CN"), `${id} -> ${query}`).toBe(true);
      }
    }

    // International vendors keep matching their English ids and names.
    expect(vendorMatchesQuery(vendor("alibaba", "Alibaba"), "alibaba", "en-US")).toBe(true);
    expect(vendorMatchesQuery(vendor("moonshotai", "Moonshot AI"), "moonshot", "en-US")).toBe(true);
    expect(vendorMatchesQuery(vendor("siliconflow", "SiliconFlow"), "silicon", "en-US")).toBe(true);
    expect(vendorMatchesQuery(vendor("minimax", "MiniMax"), "minimax", "en-US")).toBe(true);
    expect(vendorMatchesQuery(vendor("openai", "OpenAI"), "open", "en-US")).toBe(true);

    expect(vendorMatchesQuery(vendor("zhipuai", "Zhipu AI"), "ali", "zh-CN")).toBe(false);
    expect(vendorMatchesQuery(vendor("zhipuai", "Zhipu AI"), "   ", "zh-CN")).toBe(false);
  });

  it("names the alias only when the search matched through it instead of the card name", () => {
    const volcengine = vendor("volcengine", "Volcengine Ark");
    expect(vendorMatchedAlias(volcengine, "豆包", "zh-CN")).toBe("豆包");
    expect(vendorMatchedAlias(volcengine, "豆包大模型", "zh-CN")).toBe("豆包大模型");
    expect(vendorMatchedAlias(volcengine, "豆", "zh-CN")).toBe("豆包");
    // The visible name already carries the query, so no alias is repeated.
    expect(vendorMatchedAlias(volcengine, "火山", "zh-CN")).toBeNull();
    expect(vendorMatchedAlias(volcengine, "火山方舟", "zh-CN")).toBeNull();
    // Id or catalog-name matches without an alias hit stay a plain card.
    expect(vendorMatchedAlias(volcengine, "volc", "zh-CN")).toBeNull();
    expect(vendorMatchedAlias(volcengine, "   ", "zh-CN")).toBeNull();
    // An exact alias wins over a longer alias containing the same query.
    const alibaba = vendor("alibaba-cn", "Alibaba (China)");
    expect(vendorMatchedAlias(alibaba, "千问", "zh-CN")).toBe("千问");
    expect(vendorMatchedAlias(alibaba, "通义千问", "zh-CN")).toBe("通义千问");
    expect(vendorMatchedAlias(alibaba, "阿里云百炼", "zh-CN")).toBeNull();
    expect(
      vendorMatchedAlias(vendor("moonshotai-cn", "Moonshot AI (China)"), "月之暗面", "zh-CN"),
    ).toBe("月之暗面");
    expect(vendorMatchedAlias(vendor("minimax-cn", "MiniMax (minimax.cn)"), "海螺", "zh-CN")).toBe(
      "海螺",
    );
    // The same alias search returns the alias in English for the English card.
    expect(vendorMatchedAlias(volcengine, "豆包", "en-US")).toBe("豆包");
    expect(vendorMatchedAlias(alibaba, "千问", "en-US")).toBe("千问");
  });

  it("points Chinese key docs at domestic consoles without touching English catalog docs", () => {
    const alibabaDoc = "https://www.alibabacloud.com/help/en/model-studio/models";
    const siliconDoc = "https://cloud.siliconflow.com/models";
    const alibaba = vendor("alibaba-cn", "Alibaba (China)", alibabaDoc);
    const silicon = vendor("siliconflow-cn", "SiliconFlow (China)", siliconDoc);
    const international = vendor("siliconflow", "SiliconFlow", siliconDoc);

    expect(vendorDocUrl(alibaba, "zh-CN")).toBe("https://bailian.console.aliyun.com/");
    expect(vendorDocUrl(silicon, "zh-CN")).toBe("https://cloud.siliconflow.cn/");
    expect(vendorDocUrl(alibaba, "en-US")).toBe(alibabaDoc);
    expect(vendorDocUrl(silicon, "en-US")).toBe(siliconDoc);
    expect(vendorDocUrl(international, "zh-CN")).toBe(siliconDoc);
    expect(new URL(vendorDocUrl(alibaba, "zh-CN") ?? "").protocol).toBe("https:");
    expect(new URL(vendorDocUrl(silicon, "zh-CN") ?? "").protocol).toBe("https:");

    // Domestic vendors whose catalog docs are already Chinese stay untouched.
    const zhipuDoc = "https://docs.bigmodel.cn/cn/guide/start/pricing";
    expect(vendorDocUrl(vendor("zhipuai", "Zhipu AI", zhipuDoc), "zh-CN")).toBe(zhipuDoc);
    expect(vendorDocUrl(vendor("zhipuai", "Zhipu AI", null), "zh-CN")).toBeNull();
  });

  it("finds a vendor by the product readers type instead of its company name", () => {
    // The brand a model belongs to is what a reader remembers, in either
    // language, so the alias list carries both beside the legal names.
    expect(vendorMatchesQuery(vendor("anthropic", "Anthropic"), "Claude", "zh-CN")).toBe(true);
    expect(vendorMatchesQuery(vendor("anthropic", "Anthropic"), "克劳德", "zh-CN")).toBe(true);
    expect(vendorMatchesQuery(vendor("openai", "OpenAI"), "ChatGPT", "en-US")).toBe(true);
    expect(vendorMatchesQuery(vendor("openai", "OpenAI"), "GPT", "zh-CN")).toBe(true);
    expect(vendorMatchesQuery(vendor("google", "Google"), "Gemini", "en-US")).toBe(true);
    expect(vendorMatchesQuery(vendor("google", "Google"), "谷歌", "zh-CN")).toBe(true);
    expect(vendorMatchesQuery(vendor("alibaba-cn", "Alibaba (China)"), "通义千问", "en-US")).toBe(
      true,
    );
    // A company name still never matches another company's product.
    expect(vendorMatchesQuery(vendor("zhipuai", "Zhipu AI"), "Claude", "zh-CN")).toBe(false);
    // A domestic id keeps its Chinese aliases; the overseas fallback does not
    // borrow them, so one Chinese search reaches one vendor rather than both
    // endpoints of the same company.
    expect(vendorAliases("alibaba-cn")).toContain("千问");
    expect(vendorAliases("alibaba")).not.toContain("千问");
    expect(vendorAliases("moonshotai-cn")).toContain("kimi");
    expect(vendorAliases("moonshotai")).not.toContain("kimi");
  });

  it("folds the spelling variations readers type into one query", () => {
    expect(normalizeVendorTerm("  Claude ")).toBe("claude");
    expect(normalizeVendorTerm("ClAu-de")).toBe("claude");
    expect(normalizeVendorTerm("ＯＰＥＮ　AI")).toBe("openai");
    expect(normalizeVendorTerm("Open_Router")).toBe("openrouter");
    // Every typed word must appear: a stray term keeps the row out even when
    // the rest of the query matches the brand.
    const moonshot = vendor("moonshotai", "Moonshot AI");
    expect(vendorMatchesQuery(moonshot, "Moonshot", "en-US")).toBe(true);
    expect(vendorMatchesQuery(moonshot, "moon rover", "en-US")).toBe(false);
    const alibaba = vendor("alibaba-cn", "Alibaba (China)");
    expect(vendorMatchesQuery(alibaba, "通义 千问", "zh-CN")).toBe(true);
    expect(vendorMatchesQuery(alibaba, "通义　千问", "zh-CN")).toBe(true);
  });
});
