// A one-to-one follow-up is ordinary readable text plus the existing reply_to
// link. Older clients and the Bot see the same excerpt, not markup carrying
// private UI state. The optional DOM offset only disambiguates a live draft.
export interface ChatQuote {
  messageId: string;
  text: string;
  offset?: number;
}

export function withChatQuote(quote: ChatQuote, text: string): string {
  const excerpt = quote.text
    .trim()
    .split(/\r\n?|\n/)
    .map((line) => `> ${line}`)
    .join("\n");
  return text ? `${excerpt}\n\n${text}` : excerpt;
}

// Never reinterpret a plain User message beginning with '>', or a Group reply.
// Only the initial, explicitly linked quote is distinct from the literal draft.
export function readChatQuote(
  text: string,
  replyTo: string | null | undefined,
): { quote: ChatQuote; body: string } | null {
  if (!replyTo || !text.startsWith("> ")) return null;
  const split = text.indexOf("\n\n");
  const lines = (split < 0 ? text : text.slice(0, split)).split("\n");
  if (!lines.every((line) => line.startsWith("> "))) return null;
  const excerpt = lines.map((line) => line.slice(2)).join("\n");
  if (!excerpt.trim()) return null;
  return {
    quote: { messageId: replyTo, text: excerpt },
    body: split < 0 ? "" : text.slice(split + 2),
  };
}
