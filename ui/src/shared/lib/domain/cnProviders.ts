import type { CatalogVendor } from "@/shared/api";
import { type Locale, locale } from "@/shared/i18n";

// Vendors that serve mainland China readers directly, in the order the
// Chinese popular grid leads with. Every identifier exists in the bundled
// models.dev catalog; `deepseek`, `zhipuai`, and `volcengine` already point at
// their direct endpoints, while the `-cn` entries and domestic platforms keep
// a Chinese key off the overseas endpoints that answer it with 401.
export const CN_DIRECT_VENDOR_IDS = [
  "deepseek",
  "alibaba-cn",
  "moonshotai-cn",
  "volcengine",
  "zhipuai",
  "siliconflow-cn",
  "minimax-cn",
  "stepfun",
  "tencent-tokenhub",
] as const;

// The familiar international order the English popular grid has always shown.
// Callers import it from the form; the form re-exports it for compatibility.
export const POPULAR_VENDOR_ORDER = [
  "openai",
  "anthropic",
  "deepseek",
  "siliconflow",
  "alibaba",
  "moonshotai",
  "zhipuai",
  "volcengine",
  "fireworks-ai",
  "minimax",
  "openrouter",
  "google",
  "xai",
  "groq",
  "mistral",
];

// Chinese readers see the domestic direct endpoints first, then the common
// international providers. The rest of the catalog stays searchable, and the
// international vendor ids remain here as fallbacks for catalogs that do not
// list the domestic entry.
export const ZH_POPULAR_VENDOR_ORDER = [
  ...CN_DIRECT_VENDOR_IDS,
  "openai",
  "anthropic",
  "google",
  "alibaba",
  "moonshotai",
  "siliconflow",
  "minimax",
  "openrouter",
  "xai",
  "groq",
  "mistral",
  "fireworks-ai",
];

// Six tiles fill two rows of the three-column quick grid. The Chinese grid
// holds twelve: all nine domestic direct endpoints plus three international
// providers, so neither side crowds the other off the first screen.
export const POPULAR_VENDOR_LIMIT = 6;
export const ZH_POPULAR_VENDOR_LIMIT = 12;

export function popularVendorOrder(language: Locale = locale()): string[] {
  return language === "zh-CN" ? [...ZH_POPULAR_VENDOR_ORDER] : [...POPULAR_VENDOR_ORDER];
}

export function popularVendorLimit(language: Locale = locale()): number {
  return language === "zh-CN" ? ZH_POPULAR_VENDOR_LIMIT : POPULAR_VENDOR_LIMIT;
}

// Concise Chinese brand names that fit the quick tiles. Search aliases below
// still match the legal company names and common alternative names.
export const ZH_VENDOR_DISPLAY_NAMES: Readonly<Record<string, string>> = {
  deepseek: "DeepSeek",
  "alibaba-cn": "阿里云百炼",
  "moonshotai-cn": "Kimi",
  volcengine: "火山方舟",
  zhipuai: "智谱",
  "siliconflow-cn": "硅基流动",
  "minimax-cn": "MiniMax",
  stepfun: "阶跃星辰",
  "tencent-tokenhub": "腾讯云大模型",
};

export function vendorDisplayName(
  vendor: Pick<CatalogVendor, "id" | "name">,
  language: Locale = locale(),
): string {
  if (language === "zh-CN") return ZH_VENDOR_DISPLAY_NAMES[vendor.id] ?? vendor.name;
  return vendor.name;
}

// Domestic key consoles for vendors whose catalog docs still point at their
// international storefronts.
const DOC_OVERRIDES: Readonly<Record<string, string>> = {
  "alibaba-cn": "https://bailian.console.aliyun.com/",
  "siliconflow-cn": "https://cloud.siliconflow.cn/",
};

export function vendorDocUrl(
  vendor: Pick<CatalogVendor, "id" | "doc">,
  language: Locale = locale(),
): string | null {
  if (language === "zh-CN") return DOC_OVERRIDES[vendor.id] ?? vendor.doc;
  return vendor.doc;
}

// Chinese brand names and common aliases, matched case-insensitively beside
// the vendor id and English catalog name. Keeping them here means a search
// for “智谱”, “豆包”, or “通义” finds the same card as the English name.
export const VENDOR_ALIASES: Readonly<Record<string, readonly string[]>> = {
  deepseek: ["深度求索"],
  "alibaba-cn": ["阿里云百炼", "百炼", "通义", "通义千问", "千问", "qwen", "阿里云", "dashscope"],
  "moonshotai-cn": ["月之暗面", "kimi", "moonshot"],
  volcengine: ["火山方舟", "火山", "火山引擎", "豆包", "豆包大模型", "seed", "方舟", "ark"],
  zhipuai: ["智谱", "智谱清言", "glm"],
  "siliconflow-cn": ["硅基流动", "硅基", "siliconflow"],
  "minimax-cn": ["minimax", "海螺", "海螺 AI"],
  stepfun: ["阶跃星辰", "阶跃", "stepfun"],
  "tencent-tokenhub": ["腾讯", "腾讯云", "腾讯云大模型", "混元", "hunyuan", "tokenhub"],
};

export function vendorMatchesQuery(
  vendor: Pick<CatalogVendor, "id" | "name">,
  query: string,
  language: Locale = locale(),
): boolean {
  const needle = query.trim().toLowerCase();
  if (needle === "") return false;
  const terms = [
    vendor.id,
    vendor.name,
    vendorDisplayName(vendor, language),
    ...(VENDOR_ALIASES[vendor.id] ?? []),
  ];
  return terms.some((term) => term.toLowerCase().includes(needle));
}

// The alias a search matched when the card's own name does not carry the
// query. An exact alias wins over a longer one, so “千问” names 千问 rather
// than its longer 通义千问 form; the card renders it in parentheses only while
// this search is active, never as a fixed subtitle.
export function vendorMatchedAlias(
  vendor: Pick<CatalogVendor, "id" | "name">,
  query: string,
  language: Locale = locale(),
): string | null {
  const needle = query.trim().toLowerCase();
  if (needle === "") return null;
  if (vendorDisplayName(vendor, language).toLowerCase().includes(needle)) return null;
  const matches = (VENDOR_ALIASES[vendor.id] ?? []).filter((alias) =>
    alias.toLowerCase().includes(needle),
  );
  if (matches.length === 0) return null;
  return (
    matches.find((alias) => alias.toLowerCase() === needle) ??
    matches.reduce((shortest, alias) => (alias.length < shortest.length ? alias : shortest))
  );
}
