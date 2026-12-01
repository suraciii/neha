// A Bot's picture: the client draws it from the name, so the same Bot wears
// the same picture in the Chat list, the Chat header, and its Messages.
import { describe, expect, it, vi } from "vitest";

import { space } from "@/test/fakeSpace";
import { element, openChat, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function pictureOf(node: Element): { shape: string; colour: string; value: string | null } {
  const shape = Array.from(node.classList).find((name) => name.startsWith("bav-shape--"));
  const colour = Array.from(node.classList).find((name) => name.startsWith("bav-c--"));
  const value = node.querySelector("svg[data-die-value]")?.getAttribute("data-die-value") ?? null;
  if (!shape || !colour || value === null) throw new Error("the node is not a Bot picture");
  return { shape, colour, value };
}

describe("Bot pictures", () => {
  it("draws the same picture wherever a Bot appears", async () => {
    const view = await openChat();

    const header = element(view, ".chat__head .bav");
    const row = element(view, ".roster__row.is-active .bav");
    const empty = element(view, ".chat__empty-avatar .bav");

    const picture = pictureOf(header);
    expect(pictureOf(row)).toEqual(picture);
    expect(pictureOf(empty)).toEqual(picture);
  });

  it("keeps a chosen picture in the header, row, and empty state", async () => {
    space.bot.picture = { shape: "star", colour: "green", value: 13 };
    const view = await openChat();

    const expected = { shape: "bav-shape--star", colour: "bav-c--green", value: "13" };
    expect(pictureOf(element(view, ".chat__head .bav"))).toEqual(expected);
    expect(pictureOf(element(view, ".roster__row.is-active .bav"))).toEqual(expected);
    expect(pictureOf(element(view, ".chat__empty-avatar .bav"))).toEqual(expected);
  });

  it("keeps the picture in the header and the author in a hidden label", async () => {
    space.messages.push({
      id: "m1",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "The report is ready.",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: null,
      file: null,
    });
    const view = await openChat();

    // The conversation repeats no author row and no picture: the header
    // carries the Bot's identity, and the hidden label keeps who wrote each
    // Message available to assistive tech.
    expect(element(view, ".chat__turn--bot .chat__author-sr").textContent).toBe("Scout");
    expect(view.container.querySelector(".chat__turn--bot .bav")).toBeNull();
    expect(element(view, ".chat__turn--bot .chat__text").textContent).toBe("The report is ready.");
  });

  it("keeps every picture out of the reader's way, while the text names the Bot", async () => {
    const view = await openChat();

    const header = element(view, ".chat__head");
    expect(header.textContent).toContain("Scout");

    for (const picture of view.container.querySelectorAll(".bav")) {
      expect(picture.getAttribute("aria-hidden")).toBe("true");
      expect(picture.hasAttribute("role")).toBe(false);
    }
  });
});
