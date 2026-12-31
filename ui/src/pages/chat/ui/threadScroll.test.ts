import { describe, expect, it } from "vitest";
import { compensateStreamPosition, readStreamPosition } from "./threadScroll";

describe("threadScroll", () => {
  it("reads the stream's scroll metrics", () => {
    expect(readStreamPosition({ scrollTop: 12, clientHeight: 300, scrollHeight: 900 })).toEqual({
      scrollTop: 12,
      clientHeight: 300,
      scrollHeight: 900,
    });
  });

  it("keeps a reader partway through on the same content when the viewport height changes", () => {
    expect(
      compensateStreamPosition(
        { scrollTop: 300, clientHeight: 500, scrollHeight: 2000 },
        456,
        2000,
      ),
    ).toBe(344);
    expect(
      compensateStreamPosition(
        { scrollTop: 300, clientHeight: 500, scrollHeight: 2000 },
        560,
        2000,
      ),
    ).toBe(240);
  });

  it("follows the foot when the reader was already at the bottom", () => {
    expect(
      compensateStreamPosition(
        { scrollTop: 1500, clientHeight: 500, scrollHeight: 2000 },
        456,
        2000,
      ),
    ).toBe(1544);
    expect(
      compensateStreamPosition(
        { scrollTop: 1500, clientHeight: 500, scrollHeight: 2000 },
        456,
        2100,
      ),
    ).toBe(1644);
  });

  it("clamps the compensated position to the scrollable range", () => {
    expect(
      compensateStreamPosition({ scrollTop: 0, clientHeight: 500, scrollHeight: 600 }, 400, 600),
    ).toBe(100);
    expect(
      compensateStreamPosition({ scrollTop: 40, clientHeight: 500, scrollHeight: 600 }, 900, 500),
    ).toBe(0);
  });
});
