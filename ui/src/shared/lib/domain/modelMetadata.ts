import type {
  Model,
  ModelOverrideField,
  ModelOverrides,
  ModelSource,
  PreviewModel,
} from "@/shared/api";

// The source a field shows after sparse overrides are applied. A legacy manual
// Model keeps its recorded values until an Admin resets them, so those values
// are custom rather than catalog or endpoint metadata.
export type FieldSource = "catalog" | "discovered" | "fallback" | "custom";

export function sourceOf(
  model: Pick<Model, "name" | "source">,
  vendor?: string | null,
): ModelSource {
  if (model.source) return model.source;
  if (vendor) return { kind: "catalog", vendor, model: model.name };
  return { kind: "fallback" };
}

export function hasOverrides(overrides: ModelOverrides | null | undefined): boolean {
  // The pause switch belongs to the row, not to the Model's metadata: the
  // backend's `is_empty_except_enabled` keeps it out of "customized" too.
  return Object.entries(overrides ?? {}).some(
    ([field, value]) => field !== "enabled" && value !== null && value !== undefined,
  );
}

// Endpoint discovery only supplies the two limits. Capabilities it does not
// disclose keep the conservative fallback even when the Model as a whole was
// discovered.
export function fieldSource(
  source: ModelSource,
  overrides: ModelOverrides | null | undefined,
  field: ModelOverrideField,
): FieldSource {
  if (overrides?.[field] !== null && overrides?.[field] !== undefined) return "custom";
  if (source.kind === "legacy") return "custom";
  if (source.kind === "catalog") return "catalog";
  if (source.kind === "discovered" && (field === "context_limit" || field === "max_output")) {
    return "discovered";
  }
  return "fallback";
}

export function modelFieldSource(
  model: Pick<Model, "name" | "source" | "overrides" | "field_sources">,
  vendor: string | null | undefined,
  field: ModelOverrideField,
): FieldSource {
  if (field === "enabled") {
    return model.overrides?.enabled === false ? "custom" : "fallback";
  }
  const recorded = model.field_sources?.[field as keyof typeof model.field_sources];
  if (recorded === "legacy" || recorded === "operator") return "custom";
  if (
    recorded === "catalog" ||
    recorded === "discovered" ||
    recorded === "fallback" ||
    recorded === "custom"
  ) {
    return recorded;
  }
  if (field === "pricing") return model.overrides?.pricing ? "custom" : "fallback";
  return fieldSource(sourceOf(model, vendor), model.overrides, field);
}

// A Model with any sparse choice wears the custom mark; resetting its last
// choice restores the mark of the metadata it inherits.
export function badgeSource(
  model: Pick<Model, "name" | "source" | "overrides">,
  vendor?: string | null,
): FieldSource {
  if (hasOverrides(model.overrides)) return "custom";
  const source = sourceOf(model, vendor);
  return source.kind === "legacy" ? "custom" : source.kind;
}

export function metadataUnavailable(
  model: Pick<Model, "name" | "source" | "metadata_unavailable">,
  vendor?: string | null,
): boolean {
  return model.metadata_unavailable ?? sourceOf(model, vendor).kind === "fallback";
}

/** Protocols whose wire request omits max output when no ceiling was stated. */
export function protocolAllowsUnsetMaxOutput(protocol: string | null | undefined): boolean {
  return protocol === "chat_completions" || protocol === "openai_responses";
}

/**
 * Whether this Model currently leaves max output to the Provider's own default
 * (an optional-cap protocol whose max_output field is still on fallback).
 */
export function maxOutputIsAuto(
  model: Pick<Model, "name" | "source" | "overrides" | "field_sources">,
  vendor: string | null | undefined,
  protocol: string | null | undefined,
): boolean {
  return (
    protocolAllowsUnsetMaxOutput(protocol) &&
    modelFieldSource(model, vendor, "max_output") === "fallback"
  );
}

export function deprecated(model: Pick<PreviewModel, "status"> | Pick<Model, "status">): boolean {
  return model.status === "deprecated";
}
