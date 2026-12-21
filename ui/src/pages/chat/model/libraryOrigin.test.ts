import { describe, expect, it } from "vitest";
import type { Card, Message } from "@/shared/api";
import { fileOf } from "@/test/fakeSpace";
import type { LibraryItem } from "./library";
import { messageHasLocateTarget, resolveLibraryOrigin } from "./libraryOrigin";

function message(id: string, fileIds: string[], overrides: Partial<Message> = {}): Message {
  return {
    id,
    chat: "h1",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "",
    at: "2026-01-01T00:00:00.000Z",
    seq: id,
    run: "r1",
    file: fileIds[0] ?? null,
    files: fileIds,
    ...overrides,
  };
}

function fileItem(overrides: Partial<ReturnType<typeof fileOf>> = {}): LibraryItem {
  return {
    kind: "file",
    id: "f1",
    file: fileOf({ id: "f1", chat: "h1", name: "lesson.pdf", ...overrides }),
  };
}

function pageItem(overrides: { id?: string; chat?: string; title?: string } = {}): LibraryItem {
  return {
    kind: "page",
    id: overrides.id ?? "pg1",
    page: {
      id: overrides.id ?? "pg1",
      chat: overrides.chat ?? "h1",
      title: overrides.title ?? "Lesson",
      current_version: 1,
      owner: "u1",
      bot: "b1",
      access: { kind: "owner_only" },
      shared: false,
      updated: "2026-01-01T00:00:00.000Z",
    },
  };
}

function pageCard(page: string, version = 1): Card {
  return { kind: "page", input: { page, version } };
}

describe("resolving a Library item's origin", () => {
  it("resolves a File only through an exact File id in one loaded Message of this Chat", () => {
    const item = fileItem();
    expect(
      resolveLibraryOrigin(item, "h1", [message("m1", ["f1"]), message("m2", ["f2"])]),
    ).toEqual({ kind: "file", chatId: "h1", messageId: "m1", fileId: "f1", name: "lesson.pdf" });
    // A same-name File with another id is not the item.
    const other = fileItem({ id: "f9", name: "lesson.pdf" });
    expect(resolveLibraryOrigin(other, "h1", [message("m1", ["f1"])])).toBeNull();
  });

  it("withholds the entry when the File is stored only, attached to another Chat, or referenced more than once", () => {
    const item = fileItem();
    expect(resolveLibraryOrigin(item, "h1", [])).toBeNull();
    expect(resolveLibraryOrigin(item, "h1", [message("m1", ["f1"], { chat: "h2" })])).toBeNull();
    expect(
      resolveLibraryOrigin(fileItem({ chat: "h2" }), "h1", [message("m1", ["f1"])]),
    ).toBeNull();
    expect(
      resolveLibraryOrigin(item, "h1", [message("m1", ["f1"]), message("m2", ["f1"])]),
    ).toBeNull();
    expect(resolveLibraryOrigin(item, null, [message("m1", ["f1"])])).toBeNull();
  });

  it("does not count a Thread reply as a row of the Chat", () => {
    const item = fileItem();
    expect(
      resolveLibraryOrigin(item, "h1", [message("m1", ["f1"], { thread_id: "root" })]),
    ).toBeNull();
    expect(
      resolveLibraryOrigin(item, "h1", [message("m1", ["f1"], { thread_id: "m1" })]),
    ).not.toBeNull();
  });

  it("resolves a Page only through a well-formed Page Card naming it in one loaded Message", () => {
    const item = pageItem();
    const cardMessage = message("m1", [], { card: pageCard("pg1") });
    expect(resolveLibraryOrigin(item, "h1", [cardMessage])).toEqual({
      kind: "page",
      chatId: "h1",
      messageId: "m1",
      pageId: "pg1",
      name: "Lesson",
    });
    // Two Cards for the same Page are ambiguous; a Page from another Chat and
    // a malformed Card never resolve.
    expect(
      resolveLibraryOrigin(item, "h1", [cardMessage, message("m2", [], { card: pageCard("pg1") })]),
    ).toBeNull();
    expect(resolveLibraryOrigin(pageItem({ chat: "h2" }), "h1", [cardMessage])).toBeNull();
    expect(
      resolveLibraryOrigin(item, "h1", [
        message("m1", [], { card: { kind: "page", input: { page: "pg1" } } }),
      ]),
    ).toBeNull();
    expect(
      resolveLibraryOrigin(item, "h1", [message("m1", [], { card: pageCard("pg2") })]),
    ).toBeNull();
  });

  it("re-checks a loaded Message's exact target before acting on a locate request", () => {
    const found = message("m1", ["f1"]);
    expect(
      messageHasLocateTarget(found, {
        kind: "file",
        messageId: "m1",
        fileId: "f1",
      }),
    ).toBe(true);
    expect(
      messageHasLocateTarget(found, {
        kind: "file",
        messageId: "m1",
        fileId: "f2",
      }),
    ).toBe(false);
    const card = message("m2", [], { card: pageCard("pg1") });
    expect(messageHasLocateTarget(card, { kind: "page", messageId: "m2", pageId: "pg1" })).toBe(
      true,
    );
    expect(messageHasLocateTarget(card, { kind: "page", messageId: "m2", pageId: "pg2" })).toBe(
      false,
    );
  });
});
