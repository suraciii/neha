// One rule decides whether a Run's failure points at the Model or Provider
// layer. Run details and the Activity card both offer Settings → Models by it,
// so the shortcut appears in both surfaces for the same reasons.

const MODEL_FAILURE_MARKERS = [
  "provider",
  "model",
  "api key",
  "credential",
  "unauthorized",
  "base url",
  "/v1",
];

/** Whether a Run failure names its Model or Provider rather than a tool. */
export function failureLooksLikeModel(failure: string | null | undefined): boolean {
  const text = (failure ?? "").toLowerCase();
  return MODEL_FAILURE_MARKERS.some((marker) => text.includes(marker));
}
