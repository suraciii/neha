// A cosmetic roll for a Bot's d20 identity. Callers persist the result with
// the picture; Math.random is enough for a face, not a security decision.
export function rollD20(): number {
  return Math.floor(Math.random() * 20) + 1;
}
