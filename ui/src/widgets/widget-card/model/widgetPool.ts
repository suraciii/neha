// Shared LRU pool capping simultaneous live widget iframes across the
// conversation timeline so long chats stay responsive and memory-bounded.
// Offscreen widgets dehydrate to a lightweight summary placeholder and
// automatically rehydrate when scrolled back into view.

export const MAX_ACTIVE_WIDGETS = 4;

interface PoolEntry {
  id: string;
  pinned: boolean;
  evict: () => void;
}

const activeOrder: PoolEntry[] = [];

/**
 * Claims an active iframe slot for `id`, evicting the oldest non-pinned widget
 * when the pool exceeds `MAX_ACTIVE_WIDGETS`.
 */
export function claimWidgetSlot(id: string, evict: () => void, pinned = false): void {
  const existingIdx = activeOrder.findIndex((entry) => entry.id === id);
  if (existingIdx >= 0) {
    const existing = activeOrder.splice(existingIdx, 1)[0];
    if (existing) {
      existing.evict = evict;
      existing.pinned = pinned;
      activeOrder.push(existing);
    }
    return;
  }
  activeOrder.push({ id, pinned, evict });
  while (activeOrder.length > MAX_ACTIVE_WIDGETS) {
    const candidateIdx = activeOrder.findIndex((entry) => !entry.pinned && entry.id !== id);
    if (candidateIdx < 0) break;
    const evicted = activeOrder.splice(candidateIdx, 1)[0];
    if (evicted) evicted.evict();
  }
}

/** Updates whether `id` is pinned (for example while expanded fullscreen). */
export function pinWidgetSlot(id: string, pinned: boolean): void {
  const entry = activeOrder.find((item) => item.id === id);
  if (entry) entry.pinned = pinned;
}

/** Releases a widget's slot when unmounted or dehydrated. */
export function releaseWidgetSlot(id: string): void {
  const idx = activeOrder.findIndex((entry) => entry.id === id);
  if (idx >= 0) activeOrder.splice(idx, 1);
}

/** Resets pool state (used by unit tests). */
export function clearWidgetPool(): void {
  activeOrder.length = 0;
}

export function activeWidgetCount(): number {
  return activeOrder.length;
}
