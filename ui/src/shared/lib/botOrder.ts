// The roster and its keyboard shortcuts read one Bot order. The caller's
// Primary Bot is first; every other Bot keeps the identifier order.
export function orderBots<T extends { id: string; primary?: boolean }>(bots: readonly T[]): T[] {
  return [...bots].sort((left, right) => {
    if (left.primary === true && right.primary !== true) return -1;
    if (right.primary === true && left.primary !== true) return 1;
    return left.id.localeCompare(right.id);
  });
}
