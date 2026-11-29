// A Bot's picture: the client draws it from the name, so the same Bot wears
// the same picture in the Chat list, the Chat header, and its Messages.
import { describe, expect, it, vi } from "vitest";

import { space } from "./test/fakeSpace";
import { element, openChat, useView } from "./test/view";

vi.mock("./lib/ws", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./lib/ws")>()),
  Commands: (await import("./test/fakeSpace")).FakeCommands,
}));

useView();

function pictureOf(node: Element): { shape: string; colour: string } {
  const shape = Array.from(node.classList).find((name) => name.startsWith("bav-shape--"));
  const colour = Array.from(node.classList).find((name) => name.startsWith("bav-c--"));
  if (!shape || !colour) throw new Error("the node is not a Bot picture");
  return { shape, colour };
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

  it("wears the picture on a run of the Bot's turns", async () => {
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

    // The author line carries the picture once for the run, and its text names
    // the Bot, so the picture never has to.
    const author = element(view, ".chat__turn--bot .chat__author");
    expect(pictureOf(element(view, ".chat__head .bav"))).toEqual(
      pictureOf(element(view, ".chat__turn--bot .chat__author .bav")),
    );
    expect(author.textContent).toContain("Scout");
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
