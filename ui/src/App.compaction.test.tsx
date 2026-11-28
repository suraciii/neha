// What a Chat shows where its compaction left the boundary: the stream marks
// where the summary starts, keeps every Message, and opens the summary only
// when the reader chooses the mark.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { space } from "./test/fakeSpace";
import { element, openChat, renderApp, useView, type View } from "./test/view";
import type { Message } from "./types";

vi.mock("./lib/ws", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./lib/ws")>()),
  Commands: (await import("./test/fakeSpace")).FakeCommands,
}));

useView();

const SUMMARY = "Earlier Messages covered the launch plan.";

// One Message of the Chat's record as chat_read answers it. The boundary
// Message carries the compacted mark and its summary; every other Message
// leaves both away.
function messageOf(
  id: string,
  author: "user" | "bot",
  text: string,
  seq: string,
  summary: string | null = null,
): Message {
  return {
    id,
    chat: "h1",
    author: author === "user" ? { kind: "user", id: "u1" } : { kind: "bot", id: "b1" },
    acting: author === "user" ? null : "u1",
    text,
    at: "2026-01-01T00:00:00.000Z",
    seq,
    run: null,
    file: null,
    ...(summary === null ? {} : { compacted: true, compacted_summary: summary }),
  };
}

// The three Messages a compacted Chat keeps: the boundary is the second one.
function compactedChat() {
  space.messages = [
    messageOf("m1", "user", "Please plan the launch.", "1"),
    messageOf("m2", "bot", "Here is the plan.", "2", SUMMARY),
    messageOf("m3", "user", "Start with the first step.", "3"),
  ];
}

// The mark the Chat shows at a compaction boundary, when it shows one.
function marker(view: View): HTMLButtonElement | null {
  return view.container.querySelector<HTMLButtonElement>(".chat__compacted");
}

// The summary the mark opens, when the mark is open.
function summaryOf(view: View): HTMLElement | null {
  return view.container.querySelector<HTMLElement>(".chat__compacted-summary");
}

// Chooses the mark once, the way a reader does.
function choose(view: View): void {
  flush(() => fireEvent.click(marker(view)!));
}

describe("App chat compaction", () => {
  it("keeps the mark closed and opens its summary on a choice", async () => {
    compactedChat();
    const view = await openChat();

    // The mark sits in the boundary Message's row, after it and before the next
    // Message, so the reader sees where the summary starts.
    const boundary = element(view, '[data-message="m2"]');
    const row = boundary.parentElement;
    expect(row?.querySelector(".chat__compacted")?.textContent).toBe(
      "Earlier Messages were compacted",
    );
    const stream = element(view, ".chat__stream").textContent ?? "";
    expect(stream.indexOf("Here is the plan.")).toBeLessThan(
      stream.indexOf("Earlier Messages were compacted"),
    );
    expect(stream.indexOf("Earlier Messages were compacted")).toBeLessThan(
      stream.indexOf("Start with the first step."),
    );

    // Closed by default: the summary is not in the stream.
    expect(marker(view)?.getAttribute("aria-expanded")).toBe("false");
    expect(summaryOf(view)).toBeNull();
    expect(stream).not.toContain(SUMMARY);

    // A choice opens the summary that stands in for the compacted span.
    choose(view);
    expect(marker(view)?.getAttribute("aria-expanded")).toBe("true");
    expect(summaryOf(view)?.textContent).toBe(SUMMARY);
    expect(element(view, ".chat__stream").textContent).toContain(SUMMARY);

    // A second choice closes it again.
    choose(view);
    expect(marker(view)?.getAttribute("aria-expanded")).toBe("false");
    expect(summaryOf(view)).toBeNull();

    // The Messages above the boundary still show: compaction changes only what
    // the Model reads.
    expect(element(view, ".chat__stream").textContent).toContain("Please plan the launch.");
  });

  it("keeps the mark, its summary, and its closed state when the page reloads", async () => {
    compactedChat();
    const view = await openChat();
    expect(marker(view)).toBeTruthy();
    choose(view);

    // A reload reads the Chat's record again. The mark and its summary come
    // from the Message's own fields, so they are there rather than only in the
    // page's live state, and the mark starts closed again.
    const reloaded = renderApp();
    await waitFor(() => expect(marker(reloaded)).toBeTruthy());
    expect(marker(reloaded)?.textContent).toBe("Earlier Messages were compacted");
    expect(marker(reloaded)?.getAttribute("aria-expanded")).toBe("false");
    expect(summaryOf(reloaded)).toBeNull();
    choose(reloaded);
    expect(summaryOf(reloaded)?.textContent).toBe(SUMMARY);
  });

  it("marks a compaction that lands while the Chat is open", async () => {
    space.messages = [
      messageOf("m1", "user", "Please plan the launch.", "1"),
      messageOf("m2", "bot", "Here is the plan.", "2"),
    ];
    const view = await openChat();
    expect(marker(view)).toBeNull();

    // Another client's Run compacts the Chat. The record writes the boundary,
    // and the page reads the Chat again.
    space.compact("2", SUMMARY);

    await waitFor(() => expect(marker(view)).toBeTruthy());
    expect(marker(view)?.getAttribute("aria-expanded")).toBe("false");
    expect(element(view, ".chat__stream").textContent).not.toContain(SUMMARY);

    choose(view);
    expect(summaryOf(view)?.textContent).toBe(SUMMARY);

    // The history stays whole around the new mark.
    const stream = element(view, ".chat__stream").textContent;
    expect(stream).toContain("Please plan the launch.");
    expect(stream).toContain("Here is the plan.");
  });
});
