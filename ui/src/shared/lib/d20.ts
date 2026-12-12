// A cosmetic roll for a Bot's d20 identity. Callers persist the result with
// the picture; Math.random is enough for a face, not a security decision.
export function rollD20(): number {
  return Math.floor(Math.random() * 20) + 1;
}

// An explicit reroll chooses uniformly from the 19 faces other than the
// current one so clicking "Roll again" always lands on a visibly new pose.
export function rollNextD20(current: number): number {
  if (!Number.isInteger(current) || current < 1 || current > 20) return rollD20();
  const next = Math.floor(Math.random() * 19) + 1;
  return next >= current ? next + 1 : next;
}
