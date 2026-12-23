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

// The product names readers type instead of the company name: the model a
// brand ships is what they remember, so searching “Claude” must reach
// Anthropic and “ChatGPT” OpenAI. Domestic vendors keep their Chinese names in
// VENDOR_ALIASES; these entries add the global vendors' product names, and the
// international ids stay without Chinese aliases so a Chinese search reaches
// the one domestic endpoint rather than its overseas fallback too.
export const VENDOR_PRODUCT_ALIASES: Readonly<Record<string, readonly string[]>> = {
  openai: ["ChatGPT", "GPT"],
  anthropic: ["Claude", "克劳德"],
  google: ["Gemini", "谷歌", "Google AI"],
  xai: ["Grok"],
  mistral: ["Mistral AI"],
  groq: ["GroqCloud"],
  openrouter: ["Open Router"],
  "fireworks-ai": ["Fireworks"],
};

// Every alias a vendor answers to, its legal names and its product names.
export function vendorAliases(id: string): readonly string[] {
  const all = [...(VENDOR_ALIASES[id] ?? [])];
  for (const alias of VENDOR_PRODUCT_ALIASES[id] ?? []) {
    if (!all.includes(alias)) all.push(alias);
  }
  return all;
}

// Fold a vendor term or a typed query the way readers vary a brand's spelling:
// NFKC turns full-width input into ASCII, case is dropped, and the separators
// people type between brand words (spaces, periods, underscores, middle dots,
// hyphens) disappear, so “Claude”, “ClAu-de”, and “ＣＬＡＵＤＥ” are one query.
export function normalizeVendorTerm(value: string): string {
  return value
    .normalize("NFKC")
    .toLowerCase()
    .replace(/[\s._\-·・]+/g, "");
}

// A query is every whitespace-separated term; a vendor matches when each term
// appears in one of its names, so “通义 千问” finds 阿里云.
function queryParts(query: string): string[] {
  return query
    .split(/\s+/)
    .map(normalizeVendorTerm)
    .filter((part) => part !== "");
}

function termMatchesQuery(term: string, parts: readonly string[]): boolean {
  const folded = normalizeVendorTerm(term);
  return parts.every((part) => folded.includes(part));
}

export function vendorMatchesQuery(
  vendor: Pick<CatalogVendor, "id" | "name">,
  query: string,
  language: Locale = locale(),
): boolean {
  const parts = queryParts(query);
  if (parts.length === 0) return false;
  const terms = [
    vendor.id,
    vendor.name,
    vendorDisplayName(vendor, language),
    ...vendorAliases(vendor.id),
  ];
  return terms.some((term) => termMatchesQuery(term, parts));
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
  const parts = queryParts(query);
  if (parts.length === 0) return null;
  if (termMatchesQuery(vendorDisplayName(vendor, language), parts)) return null;
  const matches = vendorAliases(vendor.id).filter((alias) => termMatchesQuery(alias, parts));
  if (matches.length === 0) return null;
  const wholeQuery = normalizeVendorTerm(query);
  return (
    matches.find((alias) => normalizeVendorTerm(alias) === wholeQuery) ??
    matches.reduce((shortest, alias) => (alias.length < shortest.length ? alias : shortest))
  );
}
