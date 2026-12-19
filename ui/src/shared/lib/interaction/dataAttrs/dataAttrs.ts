// The one data-* pass-through the primitives spread onto their element. Each
// property is a getter over the caller's reactive props, so a later change to a
// data attribute still reaches the rendered element instead of a stale copy.
export function dataAttrs<T extends object>(
  props: T,
): Record<string, string | boolean | undefined> {
  const result: Record<string, string | boolean | undefined> = {};
  for (const key of Object.keys(props)) {
    if (!key.startsWith("data-")) continue;
    Object.defineProperty(result, key, {
      enumerable: true,
      get: () => (props as Record<string, unknown>)[key] as string | boolean | undefined,
    });
  }
  return result;
}
