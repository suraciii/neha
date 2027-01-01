// Where a literal `@name` token may sit in a Group Message: the start or end of
// the text, whitespace, or the punctuation the composer inserts a mention
// beside. The same boundary keeps an address inside a word or an email from
// reading as a mention.
const BEFORE = /[\s([{,，。：:;；!?！？]/;
const AFTER = /[\s)\]},，。：:;；!?！？]/;
// A verified human display name may sit directly against Chinese text or
// full-width punctuation; the wire already confirmed the mention id.
const USER_BEFORE = /[\s([{,，。：:;；!?！？（）【】《》、\p{Script=Han}]/u;
const USER_AFTER = /[\s)\]},，。：:;；!?！？（）【】《》、\p{Script=Han}]/u;

export function isMentionBoundaryBefore(text: string, index: number): boolean {
  return index === 0 || BEFORE.test(text[index - 1] ?? "");
}

export function isMentionBoundaryAfter(text: string, index: number): boolean {
  return index === text.length || AFTER.test(text[index] ?? "");
}

export function isUserMentionBoundaryBefore(text: string, index: number): boolean {
  return index === 0 || USER_BEFORE.test(text[index - 1] ?? "");
}

export function isUserMentionBoundaryAfter(text: string, index: number): boolean {
  return index === text.length || USER_AFTER.test(text[index] ?? "");
}

// Whether a draft addresses a member or all Bots by name. Composer notices
// match names without regard to case; the Message renderer matches the exact
// wire name beside these same boundaries.
export function hasMentionToken(text: string, token: string): boolean {
  const haystack = text.toLowerCase();
  const needle = `@${token.toLowerCase()}`;
  let offset = 0;
  while (offset < haystack.length) {
    const index = haystack.indexOf(needle, offset);
    if (index < 0) return false;
    if (
      isMentionBoundaryBefore(haystack, index) &&
      isMentionBoundaryAfter(haystack, index + needle.length)
    ) {
      return true;
    }
    offset = index + 1;
  }
  return false;
}
