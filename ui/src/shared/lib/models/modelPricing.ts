import type { ModelPricing } from "@/shared/api";

/** True when a Model's pricing is explicitly `$0 / $0` free. */
export function pricingIsFree(pricing: ModelPricing | null | undefined): boolean {
  const tier = pricing?.context_over_200k;
  return (
    pricing != null &&
    pricing.input === 0 &&
    pricing.output === 0 &&
    (pricing.cache_read ?? 0) === 0 &&
    (pricing.cache_write ?? 0) === 0 &&
    (pricing.reasoning ?? 0) === 0 &&
    (pricing.audio_input_per_minute ?? 0) === 0 &&
    (pricing.tts_per_million_chars ?? 0) === 0 &&
    (pricing.web_search_per_1k ?? 0) === 0 &&
    (tier == null ||
      (tier.input === 0 &&
        tier.output === 0 &&
        (tier.cache_read ?? 0) === 0 &&
        (tier.cache_write ?? 0) === 0))
  );
}
