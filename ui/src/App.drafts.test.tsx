// What the composer keeps for each Chat: one draft per Chat, restored when the
// User returns to it, cleared by a send, and never carrying a picked File.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { space } from "./test/fakeSpace";
import { element, mobile, openChat, renderApp, useView, type View } from "./test/view";

vi.mock("./lib/ws", async (importOriginal) => ({
  ...(await importOriginal<typeof import("./lib/ws")>()),
  Commands: (await import("./test/fakeSpace")).FakeCommands,
}));

useView();

// The text the composer holds.
function draftText(view: View): string {
  return element<HTMLTextAreaElement>(view, "textarea").value;
}

function type(view: View, text: string) {
  flush(() =>
    fireEvent.input(element<HTMLTextAreaElement>(view, "textarea"), { target: { value: text } }),
  );
}

function submit(view: View) {
  fireEvent.submit(element(view, "form.composer"));
}

// A second Chat on the sidebar, so a test can leave one Chat for another.
function twoChats() {
  space.chats = [space.chat, space.otherChat];
}

// What the composer says while its Run waits.
function queueText(view: View): string | undefined {
  return view.container.querySelector(".composer__queue")?.textContent ?? undefined;
}

// Opens the other Chat, and waits until it is the one on screen.
async function openOtherChat(view: View) {
  fireEvent.click(element(view, ".conv:nth-of-type(2)"));
  await waitFor(() => expect(element(view, ".chat__titles h1").textContent).toBe("Quill"));
}

// Comes back to the first Chat, and waits until it is the one on screen.
async function reopenFirstChat(view: View) {
  fireEvent.click(element(view, ".conv:nth-of-type(1)"));
  await waitFor(() => expect(element(view, ".chat__titles h1").textContent).toBe("Scout"));
}

describe("App with a draft for each Chat", () => {
  it("keeps a Chat's draft while the User reads another Chat", async () => {
    twoChats();
    const view = await openChat();
    type(view, "draft for Scout");

    await openOtherChat(view);
    // The other Chat starts from its own composer, with no text of its own.
    expect(draftText(view)).toBe("");

    await reopenFirstChat(view);
    expect(draftText(view)).toBe("draft for Scout");
  });

  it("clears the draft a send uses, and keeps it clear", async () => {
    twoChats();
    const view = await openChat();
    type(view, "send me this");
    submit(view);
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));
    expect(draftText(view)).toBe("");

    await openOtherChat(view);
    await reopenFirstChat(view);
    expect(draftText(view)).toBe("");
  });

  it("keeps a picked File out of the draft a Chat restores", async () => {
    twoChats();
    const view = await openChat();
    type(view, "with a File");
    fireEvent.change(element<HTMLInputElement>(view, 'input[type="file"]'), {
      target: { files: [new File(["hello"], "notes.txt", { type: "text/plain" })] },
    });
    await waitFor(() => expect(view.container.querySelector(".attachment")).toBeTruthy());

    await openOtherChat(view);
    await reopenFirstChat(view);
    // The text returns; the File the composer held does not.
    expect(draftText(view)).toBe("with a File");
    expect(view.container.querySelector(".attachment")).toBeNull();
  });

  it("keeps a Chat's draft on a phone the same way", async () => {
    history.replaceState(null, "");
    mobile();
    twoChats();
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector(".conv")).toBeTruthy());

    fireEvent.click(element(view, ".conv"));
    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
    await waitFor(() => expect(element(view, ".chat__titles h1").textContent).toBe("Scout"));
    type(view, "phone draft");

    // Back leaves the Chat for the list, and the list opens the Chat again.
    fireEvent.click(element(view, ".chat__back"));
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeNull());
    fireEvent.click(element(view, ".conv"));
    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
    await waitFor(() => expect(element(view, ".chat__titles h1").textContent).toBe("Scout"));

    expect(draftText(view)).toBe("phone draft");
  });
});
