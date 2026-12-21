import { type Locale, type MessageKey, t } from "@/shared/i18n";

// The official index states categories in English. Known categories read as
// product labels; an index's own category keeps its words, only humanized.
const CATEGORY_KEYS: Record<string, MessageKey> = {
  communication: "browse.category.communication",
  "project-management": "browse.category.project-management",
  knowledge: "browse.category.knowledge",
  monitoring: "browse.category.monitoring",
  documentation: "browse.category.documentation",
  design: "browse.category.design",
  development: "browse.category.development",
  productivity: "browse.category.productivity",
};

// Built-in packages carry one manifest description. These are product
// copy, so a Chinese client reads Chinese instead of the manifest's English.
const DESCRIPTION_KEYS: Record<string, MessageKey> = {
  coding: "package.description.coding",
  context7: "package.description.context7",
  drawio: "package.description.drawio",
  email: "package.description.email",
  excalidraw: "package.description.excalidraw",
  fastmail: "package.description.fastmail",
  gmail: "package.description.gmail",
  github: "package.description.github",
  linear: "package.description.linear",
  notion: "package.description.notion",
  office: "package.description.office",
  sentry: "package.description.sentry",
};

// Built-in packages search under the words a reader in their own language
// would type, not only the manifest's English keywords.
const KEYWORDS_KEYS: Record<string, MessageKey> = {
  coding: "package.keywords.coding",
  context7: "package.keywords.context7",
  drawio: "package.keywords.drawio",
  email: "package.keywords.email",
  excalidraw: "package.keywords.excalidraw",
  fastmail: "package.keywords.fastmail",
  gmail: "package.keywords.gmail",
  github: "package.keywords.github",
  linear: "package.keywords.linear",
  notion: "package.keywords.notion",
  office: "package.keywords.office",
  sentry: "package.keywords.sentry",
};

// A package whose name is a product term carries localized copy instead of one
// fixed spelling.
const NAME_KEYS: Record<string, MessageKey> = {
  coding: "package.name.coding",
  email: "package.name.email",
  office: "package.name.office",
};

// Built-in packages carry one official spelling. Every other source keeps the
// name its manifest states.
const PACKAGE_NAMES: Record<string, string> = {
  context7: "Context7",
  drawio: "draw.io",
  excalidraw: "Excalidraw",
  fastmail: "Fastmail",
  gmail: "Gmail",
  github: "GitHub",
  linear: "Linear",
  notion: "Notion",
  sentry: "Sentry",
};

// The tables are object literals, so their prototype holds names such as
// `constructor`. A lookup reads only a key the table owns, and a package named
// `constructor` keeps its own spelling instead of resolving to a function.
function lookup<T>(table: Record<string, T>, key: string): T | undefined {
  return Object.hasOwn(table, key) ? table[key] : undefined;
}

function humanize(value: string): string {
  const words = value.replace(/[-_]+/g, " ").trim();
  if (words === "") return "";
  return words[0]?.toUpperCase() + words.slice(1);
}

export function categoryLabel(raw: string | null | undefined, language?: Locale): string {
  const value = raw?.trim() ?? "";
  if (value === "") return t("browse.category.other", undefined, language);
  const known = lookup(CATEGORY_KEYS, value);
  return known === undefined ? humanize(value) : t(known, undefined, language);
}

export function packageName(name: string, language?: Locale): string {
  const known = lookup(NAME_KEYS, name);
  if (known !== undefined) return t(known, undefined, language);
  return lookup(PACKAGE_NAMES, name) ?? name;
}

// Product branding belongs to the official index alone. A package from a
// repository or another index keeps the name and words its manifest states.
export function displayPackageName(
  name: string,
  source: string | null | undefined,
  language?: Locale,
): string {
  return source === "builtin://official" ? packageName(name, language) : name;
}

export function displayPackageDescription(
  name: string,
  fallback: string | null,
  source: string | null | undefined,
  language?: Locale,
): string | null {
  return source === "builtin://official" ? packageDescription(name, fallback, language) : fallback;
}

export function packageDescription(
  name: string,
  fallback: string | null,
  language?: Locale,
): string | null {
  const known = lookup(DESCRIPTION_KEYS, name);
  if (known === undefined) return fallback;
  return t(known, undefined, language);
}

export function packageKeywords(name: string, language?: Locale): string[] {
  const known = lookup(KEYWORDS_KEYS, name);
  if (known === undefined) return [];
  return t(known, undefined, language)
    .split(/\s+/)
    .filter((word) => word !== "");
}
