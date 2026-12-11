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
};

// Built-in packages carry one manifest description. These are product
// copy, so a Chinese client reads Chinese instead of the manifest's English.
const DESCRIPTION_KEYS: Record<string, MessageKey> = {
  context7: "package.description.context7",
  excalidraw: "package.description.excalidraw",
  fastmail: "package.description.fastmail",
  gmail: "package.description.gmail",
  linear: "package.description.linear",
  notion: "package.description.notion",
  sentry: "package.description.sentry",
};

function humanize(value: string): string {
  const words = value.replace(/[-_]+/g, " ").trim();
  if (words === "") return "";
  return words[0]?.toUpperCase() + words.slice(1);
}

export function categoryLabel(raw: string | null | undefined, language?: Locale): string {
  const value = raw?.trim() ?? "";
  if (value === "") return t("browse.category.other", undefined, language);
  const known = CATEGORY_KEYS[value];
  return known === undefined ? humanize(value) : t(known, undefined, language);
}

export function packageDescription(
  name: string,
  fallback: string | null,
  language?: Locale,
): string | null {
  const known = DESCRIPTION_KEYS[name];
  if (known === undefined) return fallback;
  return t(known, undefined, language);
}
