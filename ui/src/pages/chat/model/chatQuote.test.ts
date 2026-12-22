import { expect, it } from "vitest";
import { readChatQuote, withChatQuote } from "./chatQuote";

it("round-trips multiline passages without consuming the reader's own quotes or markup", () => {
  const quote = { messageId: "m1", text: "第一句\n\n> a line\n🌊" };
  const body = "> still my message\n\n**Why?**";
  const sent = withChatQuote(quote, body);
  expect(sent).toBe("> 第一句\n> \n> > a line\n> 🌊\n\n> still my message\n\n**Why?**");
  expect(readChatQuote(sent, quote.messageId)).toEqual({ quote, body });
  expect(readChatQuote(withChatQuote(quote, ""), quote.messageId)).toEqual({ quote, body: "" });
  expect(readChatQuote(sent, null)).toBeNull();
  expect(readChatQuote("> regular text\nnot a quote", "m1")).toBeNull();
});
