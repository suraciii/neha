import type { PreviewModel } from "@/shared/api";
import { deprecated } from "@/shared/lib/domain";
import { isVoiceOnlyModel } from "@/shared/lib/models";

/** A large discovered directory is curated to a short starter set. */
export const CURATED_MODEL_THRESHOLD = 6;
/** How many representative Models a large directory enables initially. */
export const CURATED_MODEL_COUNT = 3;
/** A large directory never opens with fewer than two Models checked. */
export const CURATED_MODEL_MIN = 2;

export interface PreviewCuration {
  /** Whether the directory was large enough to curate. */
  curated: boolean;
  /** Model names to enable initially. */
  selected: string[];
  /**
   * Default Model chosen for a curated directory; `null` leaves the form's
   * existing default behavior in charge, as it does for a short list.
   */
  defaultModel: string | null;
}

type ModelFamily = "qwen" | "glm" | "deepseek" | "kimi" | "seed" | "minimax" | "step" | "hunyuan";

// A vendor's own leading families come first; partner Models it hosts stay
// available but never become the default while a leading family exists. This
// keeps Volcengine on Seed/DeepSeek rather than the newest Kimi entry it hosts.
const VENDOR_FAMILY_ORDER: Readonly<Record<string, readonly ModelFamily[]>> = {
  "alibaba-cn": ["qwen", "deepseek", "kimi", "glm"],
  deepseek: ["deepseek"],
  "moonshotai-cn": ["kimi"],
  volcengine: ["seed", "deepseek", "glm", "kimi"],
  zhipuai: ["glm", "deepseek", "kimi"],
  "siliconflow-cn": ["deepseek", "qwen", "glm", "kimi", "minimax", "step"],
  "minimax-cn": ["minimax"],
  stepfun: ["step"],
  "tencent-tokenhub": ["hunyuan", "deepseek", "kimi", "glm", "minimax", "step"],
};

// Families that may take the default when a vendor hosts several. Primary
// families are the vendor's own main line plus, for Volcengine, DeepSeek.
const VENDOR_DEFAULT_FAMILIES: Readonly<Record<string, readonly ModelFamily[]>> = {
  "alibaba-cn": ["qwen"],
  deepseek: ["deepseek"],
  "moonshotai-cn": ["kimi"],
  volcengine: ["seed", "deepseek"],
  zhipuai: ["glm"],
  "siliconflow-cn": ["deepseek", "qwen", "glm", "kimi", "minimax", "step"],
  "minimax-cn": ["minimax"],
  stepfun: ["step"],
  "tencent-tokenhub": ["hunyuan", "deepseek", "kimi", "glm", "minimax", "step"],
};

// Specialized or sensitive Models are never the starter default. The boundary
// check keeps `glm-5.3-flashx-legal` filtered while leaving ordinary names be.
const SPECIALIZED_MODEL =
  /(?:^|[^a-z0-9])(?:legal|moderation|safety|guard(?:rail)?|embed(?:ding)?|rerank|tts|asr|audio|ocr|math|intent-detect|deep-research|character|healthcare|medical|clinical|finance|financial|insurance|tax)(?:$|[^a-z0-9])/i;
const EXPERIMENTAL_MODEL = /(?:^|[^a-z0-9])(?:evolving|experimental|exp)(?:$|[^a-z0-9])/i;
const FAST_MODEL =
  /(?:^|[^a-z0-9])(?:flash|flashx|lite|mini|air|small|turbo|highspeed)(?:$|[^a-z0-9])/i;

function vendorKey(vendor?: string | null): string | null {
  if (!vendor) return null;
  const key = vendor.trim().toLowerCase();
  return key === "" ? null : key;
}

function familyOrder(vendor?: string | null): readonly ModelFamily[] {
  const key = vendorKey(vendor);
  // A vendor without a known Chinese main line is not steered toward one of
  // those families; its Models rank by tier, date, and images instead.
  return (key && VENDOR_FAMILY_ORDER[key]) || [];
}

function defaultFamilies(vendor?: string | null): readonly ModelFamily[] | null {
  const key = vendorKey(vendor);
  return key ? (VENDOR_DEFAULT_FAMILIES[key] ?? null) : null;
}

function familyOf(model: PreviewModel): ModelFamily | null {
  const label = `${model.name} ${model.display_name ?? ""}`;
  if (/qwen/i.test(label)) return "qwen";
  if (/glm/i.test(label)) return "glm";
  if (/deepseek/i.test(label)) return "deepseek";
  if (/kimi|moonshot/i.test(label)) return "kimi";
  if (/doubao|seed/i.test(label)) return "seed";
  if (/minimax/i.test(label)) return "minimax";
  if (/step/i.test(label)) return "step";
  if (/hunyuan|(?:^|[^a-z])hy\d/i.test(label)) return "hunyuan";
  return null;
}

function familyRank(model: PreviewModel, vendor?: string | null): number {
  const order = familyOrder(vendor);
  const family = familyOf(model);
  if (family === null) return order.length;
  const index = order.indexOf(family);
  return index >= 0 ? index : order.length;
}

function isSpecialized(model: PreviewModel): boolean {
  return SPECIALIZED_MODEL.test(`${model.name} ${model.display_name ?? ""}`);
}

function isDefaultCandidate(model: PreviewModel): boolean {
  return !isVoiceOnlyModel(model) && model.tools && !deprecated(model) && !isSpecialized(model);
}

function modelTier(model: PreviewModel): number {
  const label = `${model.name} ${model.display_name ?? ""}`;
  if (EXPERIMENTAL_MODEL.test(label)) return 2;
  if (FAST_MODEL.test(label)) return 1;
  return 0;
}

function compareReleaseDate(left: PreviewModel, right: PreviewModel): number {
  const leftDate = left.release_date ?? "";
  const rightDate = right.release_date ?? "";
  if (leftDate === rightDate) return 0;
  // Newer dates first; a Model without a date sorts after dated ones.
  return leftDate < rightDate ? 1 : -1;
}

function compareName(left: PreviewModel, right: PreviewModel): number {
  if (left.name === right.name) return 0;
  // A stable descending id tie-break picks newer-dated ids such as
  // `doubao-seed-2-1-pro-260915` over `...260628`.
  return left.name < right.name ? 1 : -1;
}

/**
 * Whether a Model may serve as the preferred default for a vendor. The
 * backend's suggested default is kept only when it passes this check.
 */
export function isPreferredDefault(model: PreviewModel, vendor?: string | null): boolean {
  if (!isDefaultCandidate(model)) return false;
  const allowed = defaultFamilies(vendor);
  if (allowed === null) return true;
  const family = familyOf(model);
  return family !== null && allowed.includes(family);
}

/**
 * Ranks default-capable Models for a vendor: preferred series, mainline
 * before fast/experimental variants, then newer release date, image reading,
 * and a stable id tie-break. Deprecated, non-tool, and specialized Models are
 * left out.
 */
export function rankPreviewModels(models: PreviewModel[], vendor?: string | null): PreviewModel[] {
  return models.filter(isDefaultCandidate).sort((left, right) => {
    const familyDiff = familyRank(left, vendor) - familyRank(right, vendor);
    if (familyDiff !== 0) return familyDiff;
    const tierDiff = modelTier(left) - modelTier(right);
    if (tierDiff !== 0) return tierDiff;
    const dateDiff = compareReleaseDate(left, right);
    if (dateDiff !== 0) return dateDiff;
    const imageDiff = Number(right.reads_images) - Number(left.reads_images);
    if (imageDiff !== 0) return imageDiff;
    return compareName(left, right);
  });
}

/**
 * Chooses the starter selection for a discovered directory. A list of six or
 * fewer Models keeps the existing behavior and selects every Model; a larger
 * list enables a short representative set and names its default Model.
 */
export function curatePreviewModels(
  models: PreviewModel[],
  defaultModel?: string | null,
  vendor?: string | null,
): PreviewCuration {
  const allNames = models.map((model) => model.name);
  if (models.length <= CURATED_MODEL_THRESHOLD) {
    return { curated: false, selected: allNames, defaultModel: null };
  }

  const ranked = rankPreviewModels(models, vendor);
  const hinted =
    defaultModel === undefined || defaultModel === null
      ? undefined
      : models.find((model) => model.name === defaultModel);
  const primary = hinted && isPreferredDefault(hinted, vendor) ? hinted : (ranked[0] ?? null);

  const selected: string[] = [];
  const add = (name: string) => {
    if (!selected.includes(name)) selected.push(name);
  };
  if (primary) add(primary.name);
  const target = Math.min(CURATED_MODEL_COUNT, models.length);
  for (const model of ranked) {
    if (selected.length >= target) break;
    add(model.name);
  }
  // When fewer than two default-capable Models exist, still open with a
  // short list rather than an empty or single-row selection.
  const minimum = Math.min(CURATED_MODEL_MIN, models.length);
  for (const model of models) {
    if (selected.length >= minimum) break;
    add(model.name);
  }

  return { curated: true, selected, defaultModel: primary?.name ?? null };
}
