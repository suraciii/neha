// A record cursor is a canonical decimal string. Compare it as a number so
// "10" sorts after "9" and not before it, as a plain string comparison would.
export function compareSeq(left: string, right: string): number {
  if (/^\d+$/.test(left) && /^\d+$/.test(right)) {
    const a = BigInt(left);
    const b = BigInt(right);
    return a < b ? -1 : a > b ? 1 : 0;
  }
  return left < right ? -1 : left > right ? 1 : 0;
}

// Whether an event cursor is older than the card's last applied cursor. A
// card with no cursor accepts the event.
export function isOlderSeq(eventSeq: string, cardSeq: string | undefined): boolean {
  if (cardSeq === undefined || cardSeq === "") return false;
  return compareSeq(eventSeq, cardSeq) < 0;
}
