// What the composer keeps for each Chat: one draft per Chat, restored when the
// User returns to it, cleared by a send, and never carrying a picked File.

import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { FileSummary } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { appCard, appHtml, serveFiles, space } from "@/test/fakeSpace";
import {
  drain,
  element,
  mobile,
  openChat,
  record,
  renderApp,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// The pane of the Chat on screen. A Chat the reader left keeps its view mounted,
// hidden, while its apps answer the host's teardown request, so a test reads the
// composer of the pane that is not leaving.
const onScreen = ".chat-pane:not(.chat-pane--retiring)";

// A File the fake Space holds, as an upload answers with it.
const notes: FileSummary = {
  id: "f1",
  chat: "h1",
  name: "notes.txt",
  media_type: "text/plain",
  size: 5,
  sha256: "ab".repeat(32),
  author: { kind: "user", id: "u1" },
  at: "2026-01-01T00:00:00.000Z",
  seq: "2",
};

// The text the composer holds.
function draftText(view: View): string {
  return element<HTMLTextAreaElement>(view, `${onScreen} textarea`).value;
}

function type(view: View, text: string) {
  flush(() =>
    fireEvent.input(element<HTMLTextAreaElement>(view, `${onScreen} textarea`), {
      target: { value: text },
    }),
  );
}

function attach(view: View, file: File) {
  fireEvent.change(element<HTMLInputElement>(view, `${onScreen} input[type="file"]`), {
    target: { files: [file] },
  });
}

function submit(view: View) {
  fireEvent.submit(element(view, `${onScreen} form.composer`));
}

// A second Chat on the sidebar, so a test can leave one Chat for another.
function twoChats() {
  space.chats = [space.chat, space.otherChat];
}

// What the composer says while its Run waits.
function queueText(view: View): string | undefined {
  return view.container.querySelector(".composer__queue")?.textContent ?? undefined;
}

// The title of the Chat on screen: the pane that is not leaving.
function shownTitle(view: View): string {
  return element(view, `${onScreen} .chat__name-text`).textContent ?? "";
}

// Opens the sidebar's second Chat, the way a reader switches Chats.
function openOtherChat(view: View) {
  fireEvent.click(element(view, ".roster__item:nth-of-type(2) .roster__row"));
  return waitFor(() => expect(shownTitle(view)).toBe("Quill"));
}

// Comes back to the first Chat, and waits until it is the one on screen.
function reopenFirstChat(view: View) {
  fireEvent.click(element(view, ".roster__item:nth-of-type(1) .roster__row"));
  return waitFor(() => expect(shownTitle(view)).toBe("Scout"));
}

// One message the proxy frame posts to its host.
function fromProxy(frame: HTMLIFrameElement, message: unknown) {
  window.dispatchEvent(
    new MessageEvent("message", {
      data: message,
      origin: window.location.origin,
      source: frame.contentWindow as MessageEventSource,
    }),
  );
}

// One JSON-RPC message the Card sent, as the proxy relays it to the host.
function fromCard(frame: HTMLIFrameElement, payload: unknown) {
  fromProxy(frame, { neha: "sandbox-message", payload });
}

function spyPosts(frame: HTMLIFrameElement) {
  return vi.spyOn(frame.contentWindow!, "postMessage");
}

type PostSpy = ReturnType<typeof spyPosts>;

function postsOf(spy: PostSpy) {
  return spy.mock.calls.map(([message]) => message as Record<string, any>);
}

// The JSON-RPC messages the host relayed to the Card.
function postsToApp(spy: PostSpy) {
  return postsOf(spy)
    .filter((message) => message.neha === "sandbox-post")
    .map((message) => message.payload as Record<string, any>);
}

// The one teardown request the host sent the Card, when it sent it.
function teardownOf(spy: PostSpy) {
  return postsToApp(spy).find((message) => message.method === "ui/resource-teardown");
}

// The Card's frame once the proxy said ready and the host handed it the
// document. An app that mounted keeps its row — and the view holding it —
// while it answers the host's teardown request.
async function mountedApp(view: View): Promise<{ frame: HTMLIFrameElement; spy: PostSpy }> {
  await waitFor(() => expect(view.container.querySelector("iframe.app-card__frame")).toBeTruthy());
  const frame = element<HTMLIFrameElement>(view, "iframe.app-card__frame");
  const spy = spyPosts(frame);
  fromProxy(frame, { neha: "sandbox-ready" });
  await waitFor(() => expect(postsOf(spy).some((message) => message.neha === "mount")).toBe(true));
  return { frame, spy };
}

// An upload a test holds open, so it can act while the File is on its way. The
// upload answers with the File the Space took, or refuses it, when the test says.
function heldUpload() {
  const spy = vi.spyOn(api, "uploadFile");
  let accept: ((file: FileSummary) => void) | null = null;
  let refuse: ((reason: unknown) => void) | null = null;
  spy.mockImplementation(
    () =>
      new Promise<FileSummary>((resolve, reject) => {
        accept = resolve;
        refuse = reject;
      }),
  );
  return {
    spy,
    taken: (file: FileSummary) => accept?.(file),
    refused: (reason: unknown = new ApiError(500, "internal", "the Space refused the File")) =>
      refuse?.(reason),
  };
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
    attach(view, new File(["hello"], "notes.txt", { type: "text/plain" }));
    await waitFor(() => expect(view.container.querySelector(".attachment")).toBeTruthy());

    await openOtherChat(view);
    await reopenFirstChat(view);
    // The text returns; the File the composer held does not.
    expect(draftText(view)).toBe("with a File");
    expect(view.container.querySelector(".attachment")).toBeNull();
  });

  it("takes a picked File away when the Chat leaves before its app answers", async () => {
    serveFiles();
    twoChats();
    space.showAppCard(appCard, appHtml);
    const view = await openChat();
    const { frame, spy } = await mountedApp(view);
    type(view, "with a File");
    attach(view, new File(["hello"], "notes.txt", { type: "text/plain" }));
    await waitFor(() => expect(view.container.querySelector(".attachment")).toBeTruthy());

    await openOtherChat(view);
    // The view the reader left is still mounted, hidden, and its app has not
    // answered the teardown request yet: a quick return reuses this composer.
    await waitFor(() => expect(view.container.querySelector(".chat-pane--retiring")).toBeTruthy());
    expect(frame.isConnected).toBe(true);

    await reopenFirstChat(view);
    // The text returns; the File belongs to the visit that ended.
    expect(draftText(view)).toBe("with a File");
    expect(view.container.querySelector(".attachment")).toBeNull();

    // The app answers at last, so nothing is left waiting.
    const teardown = await waitFor(() => {
      const asked = teardownOf(spy);
      expect(asked).toBeTruthy();
      return asked!;
    });
    fromCard(frame, { jsonrpc: "2.0", id: teardown.id, result: {} });
    await waitFor(() => expect(frame.isConnected).toBe(false));
  });

  it("takes no File back when the upload answers after the reader left", async () => {
    serveFiles();
    twoChats();
    space.showAppCard(appCard, appHtml);
    const view = await openChat();
    const { frame, spy } = await mountedApp(view);
    const held = heldUpload();
    type(view, "held send");
    attach(view, new File(["hello"], "notes.txt", { type: "text/plain" }));
    await waitFor(() => expect(view.container.querySelector(".attachment")).toBeTruthy());
    submit(view);
    // The upload is on its way and nothing has been sent.
    await waitFor(() => expect(held.spy).toHaveBeenCalled());
    expect(space.sent).toEqual([]);

    await openOtherChat(view);
    // The view the reader left is still mounted, hidden, and its app has not
    // answered the teardown request yet.
    await waitFor(() => expect(view.container.querySelector(".chat-pane--retiring")).toBeTruthy());
    expect(frame.isConnected).toBe(true);

    // The reader comes back to the very composer they left, and only then does
    // the upload answer: nothing was sent, and the File belonged to the visit
    // that ended while the upload was on its way.
    await reopenFirstChat(view);
    held.taken(notes);
    await drain();
    flush();
    await drain();

    expect(draftText(view)).toBe("held send");
    expect(view.container.querySelector(".attachment")).toBeNull();
    expect(space.sent).toEqual([]);

    // The app answers at last, so nothing is left waiting.
    const teardown = await waitFor(() => {
      const asked = teardownOf(spy);
      expect(asked).toBeTruthy();
      return asked!;
    });
    fromCard(frame, { jsonrpc: "2.0", id: teardown.id, result: {} });
    await waitFor(() => expect(frame.isConnected).toBe(false));
  });

  it("keeps each Chat's draft its own when one Chat sends", async () => {
    twoChats();
    const view = await openChat();
    type(view, "for Scout");

    await openOtherChat(view);
    type(view, "for Quill");

    await reopenFirstChat(view);
    submit(view);
    await waitFor(() => expect(queueText(view)).toBe("Waiting in the queue"));
    expect(draftText(view)).toBe("");

    // The send cleared this Chat's draft and no other Chat's.
    await openOtherChat(view);
    expect(draftText(view)).toBe("for Quill");
  });

  it("takes its text back when the Space refuses the Message", async () => {
    const view = await openChat();
    space.refuse.message_send = new ApiError(500, "internal", "the Space said no");
    type(view, "please work");
    submit(view);
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeTruthy());

    // Nothing was sent, so the composer takes its text back.
    await waitFor(() => expect(draftText(view)).toBe("please work"));
    expect(space.sent).toEqual([]);
  });

  it("clears an offline refusal once the refreshed Computer is online", async () => {
    const view = await openChat();
    const offline = Object.assign(
      new Error("Workstation is offline, so nothing can run there now"),
      { code: "unavailable", status: 503 },
    );
    space.refuse.message_send = offline;
    type(view, "please work");
    submit(view);
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"] .banner__text')?.textContent).toContain(
        "Workstation is offline, so nothing can run there now",
      ),
    );

    delete space.refuse.message_send;
    record("neha.computer.updated", { computer: "p1", sharing: "shared" });
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"] .banner__text')).toBeNull(),
    );

    // A different failure survives a Computer refresh.
    space.refuse.message_send = Object.assign(new Error("The Provider rejected the credential."), {
      code: "provider",
      status: 400,
    });
    type(view, "please work");
    submit(view);
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"] .banner__text')?.textContent).toContain(
        "The Provider rejected the credential.",
      ),
    );
    record("neha.computer.updated", { computer: "p1", sharing: "shared" });
    await drain();
    expect(view.container.querySelector('[role="alert"] .banner__text')?.textContent).toContain(
      "The Provider rejected the credential.",
    );
  });

  it("takes its text back when the reader leaves while the upload is held", async () => {
    twoChats();
    const view = await openChat();
    const held = heldUpload();
    type(view, "held send");
    attach(view, new File(["hello"], "notes.txt", { type: "text/plain" }));
    await waitFor(() => expect(view.container.querySelector(".attachment")).toBeTruthy());
    submit(view);
    // The upload is on its way and nothing has been sent.
    await waitFor(() => expect(held.spy).toHaveBeenCalled());
    expect(space.sent).toEqual([]);

    await openOtherChat(view);
    // The upload answers after the reader moved on: the Message never left, and
    // the text lands in the draft of the Chat the reader left.
    held.taken(notes);
    await drain();

    await reopenFirstChat(view);
    expect(draftText(view)).toBe("held send");
    expect(space.sent).toEqual([]);
    expect(view.container.querySelector(".attachment")).toBeNull();
  });

  it("keeps newer text when a held upload fails", async () => {
    const view = await openChat();
    const held = heldUpload();
    type(view, "first try");
    attach(view, new File(["hello"], "notes.txt", { type: "text/plain" }));
    await waitFor(() => expect(view.container.querySelector(".attachment")).toBeTruthy());
    submit(view);
    await waitFor(() => expect(held.spy).toHaveBeenCalled());

    // The composer takes text while the upload is on its way.
    type(view, "newer words");
    held.refused();
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeTruthy());
    await drain();
    flush();
    await drain();

    // The failed send puts no older text back over the newer one.
    expect(draftText(view)).toBe("newer words");
    expect(view.container.querySelector(".attachment")).toBeNull();
  });

  it("keeps a cleared draft clear when a held upload fails", async () => {
    const view = await openChat();
    const held = heldUpload();
    type(view, "first try");
    attach(view, new File(["hello"], "notes.txt", { type: "text/plain" }));
    await waitFor(() => expect(view.container.querySelector(".attachment")).toBeTruthy());
    submit(view);
    await waitFor(() => expect(held.spy).toHaveBeenCalled());

    // The User writes something else, then takes it back: the draft they left is
    // the empty one, and a send that sent nothing must not fill it.
    type(view, "something else");
    type(view, "");
    held.refused();
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeTruthy());
    await drain();
    flush();
    await drain();

    expect(draftText(view)).toBe("");
    expect(view.container.querySelector(".attachment")).toBeNull();
  });

  it("leaves the draft alone when a send's answer is lost", async () => {
    const view = await openChat();
    // The transport marks a dispatched command whose answer never came as
    // uncertain: the Space may have recorded it.
    space.loseSendAnswer(new ProtocolError("timeout", "The Space did not answer in time.", false));
    type(view, "did it go?");
    submit(view);
    // The refresh that runs for the lost receipt already found the Message in
    // the record, so the first notice frame says delivered instead of claiming
    // it may still be on its way.
    await waitFor(() =>
      expect(element(view, ".composer__delivery-text").textContent).toBe("Delivered."),
    );
    // A lost receipt is not a definite failure: no refusal Banner, no Resend
    // wording, and nothing sent twice.
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
    expect(view.container.querySelector(".composer__failure")).toBeNull();
    expect(view.baseElement.querySelector(".banner--inchat")).toBeNull();
    expect(view.container.querySelector(".composer__check")).toBeNull();

    // The Space took the Message and never answered, so the client cannot say
    // the send failed: the Message is in the record all the same.
    expect(space.sent).toEqual([{ chat: "h1", text: "did it go?" }]);

    // The refresh is what tells the User what happened: the Message the Space
    // recorded joins the stream. The draft the send cleared stays clear, because
    // a delivery nobody can confirm is no refusal.
    const recorded = space.messages.find((message) => message.text === "did it go?");
    await waitFor(() =>
      expect(view.container.querySelector(`[data-message="${recorded?.id}"]`)).toBeTruthy(),
    );
    await drain();
    flush();
    await drain();
    expect(draftText(view)).toBe("");
  });

  it("shows a later failure after a lost receipt was confirmed delivered", async () => {
    const view = await openChat();
    space.loseSendAnswer(new ProtocolError("timeout", "The Space did not answer in time.", false));
    type(view, "did it go?");
    submit(view);
    await waitFor(() =>
      expect(element(view, ".composer__delivery-text").textContent).toBe("Delivered."),
    );
    const recorded = space.messages.find((message) => message.text === "did it go?");
    if (!recorded) throw new Error("the lost-receipt Message did not reach the record");

    // The Chat now follows a Run it can stop. A failed stop is a real write
    // failure and must reach the top Banner even though the delivered receipt
    // is still remembered beside the composer.
    space.runs["r1"] = { status: "running" };
    space.statuses["h1"] = "working";
    space.activeRuns["h1"] = "r1";
    record("neha.run.started", {
      chat: "h1",
      run: "r1",
      bot: space.bot.id,
      command: "c1",
      message: recorded.id,
    });
    const stop = await waitFor(() => element<HTMLButtonElement>(view, ".composer__stop"));
    space.refuse.run_stop = new Error("stop failed");
    try {
      flush(() => fireEvent.click(stop));
      const banner = await waitFor(() => element<HTMLElement>(view, ".banner--inchat"));
      expect(banner.textContent).toContain("The Space cannot complete this request.");
    } finally {
      space.refuse = {};
    }
  });

  it("leaves a lost receipt unconfirmed when the record has no Message", async () => {
    const view = await openChat();
    space.refuse.message_send = new ProtocolError(
      "timeout",
      "The Space did not answer in time.",
      false,
    );
    type(view, "maybe not sent");
    submit(view);
    await waitFor(() =>
      expect(element(view, ".composer__delivery-text").textContent).toBe(
        "No delivery receipt yet. The message may have been delivered.",
      ),
    );
    expect(space.sent).toEqual([]);
    expect(view.container.querySelector('[role="alert"]')).toBeNull();

    const reads = () => space.asked.filter((name) => name === "chat_read").length;
    const beforeCheck = reads();
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".composer__check")));
    await waitFor(() => expect(reads()).toBeGreaterThan(beforeCheck));
    await waitFor(() =>
      expect(element(view, ".composer__delivery-text").textContent).toBe(
        "The message is not in the record yet; there is still no receipt.",
      ),
    );
    // No automatic resend, and the reader may check again.
    expect(space.sent).toEqual([]);
    expect(view.container.querySelector(".composer__check")).toBeTruthy();
    expect(draftText(view)).toBe("");

    // The Message reaches the record later: checking again through a real
    // read confirms it, still without sending it a second time.
    space.messages.push({
      id: "m-late",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "maybe not sent",
      at: "2026-01-01T00:00:00.000Z",
      seq: "9",
      run: null,
      file: null,
    });
    const beforeLate = reads();
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".composer__check")));
    await waitFor(() => expect(reads()).toBeGreaterThan(beforeLate));
    await waitFor(() =>
      expect(element(view, ".composer__delivery-text").textContent).toBe("Delivered."),
    );
    expect(view.container.querySelector(".composer__check")).toBeNull();
    expect(space.sent).toEqual([]);
  });

  it("settles a lost receipt when its Message later joins the stream", async () => {
    const view = await openChat();
    space.refuse.message_send = new ProtocolError(
      "timeout",
      "The Space did not answer in time.",
      false,
    );
    type(view, "arrives later");
    submit(view);
    await waitFor(() =>
      expect(element(view, ".composer__delivery-text").textContent).toBe(
        "No delivery receipt yet. The message may have been delivered.",
      ),
    );
    record(
      "neha.message.added",
      { chat: "h1", message: "m-later", text: "arrives later", file: null, run: null },
      { kind: "user", id: "u1" },
    );
    await waitFor(() =>
      expect(element(view, ".composer__delivery-text").textContent).toBe("Delivered."),
    );
    expect(view.container.querySelector(".composer__check")).toBeNull();
    expect(space.sent).toEqual([]);
  });

  it("takes its text back when the connection closes before the Message is sent", async () => {
    // The transport saw the session close before it dispatched the command, so
    // it knows the Message never left: the draft comes back.
    space.refuse.message_send = new ProtocolError(
      "closed",
      "The Space connection closed before the session opened.",
    );
    const view = await openChat();
    type(view, "never sent");
    submit(view);
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeTruthy());
    expect(space.sent).toEqual([]);
    await drain();
    expect(draftText(view)).toBe("never sent");
  });

  it("keeps a Chat's draft on a phone the same way", async () => {
    history.replaceState(null, "");
    mobile();
    twoChats();
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector(".roster__row")).toBeTruthy());

    fireEvent.click(element(view, ".roster__row"));
    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
    await waitFor(() => expect(shownTitle(view)).toBe("Scout"));
    type(view, "phone draft");

    // Back leaves the Chat for the list, and the list opens the Chat again.
    fireEvent.click(element(view, ".chat__back"));
    await waitFor(() => expect(view.container.querySelector(".app--detail")).toBeNull());
    fireEvent.click(element(view, ".roster__row"));
    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
    await waitFor(() => expect(shownTitle(view)).toBe("Scout"));

    expect(draftText(view)).toBe("phone draft");
  });
});
