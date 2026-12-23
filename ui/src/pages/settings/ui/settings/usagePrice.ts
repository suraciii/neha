import type { ModelPricing, ProviderScope } from "@/shared/api";

// Billing rows store the API name as used at the time of the call. Never
// substitute a similarly named Model if a historical source is now gone.
export interface UsageModelPriceTarget {
  scope: ProviderScope;
  providerId: string;
  modelName: string;
}

export type UsageModelPrice = (
  target: UsageModelPriceTarget,
) => { pricing: ModelPricing | null; onEdit?: () => void } | null;
