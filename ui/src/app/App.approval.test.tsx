import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Approval, RecordEvent } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import { drain, element, openChat, record, renderApp, useView, type View } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

// The first action of a Bot on the User's own Computer.
const firstUse: Approval = {
  approval: "a1",
  run: "r1",
  bot: "b1",
  chat: "h1",
  action: "act1",
  step: 1,
  tool: "shell",
  summary: "printf hi > a.txt",
  reason: "first_use_local",
  rule: null,
  path_style: "posix",
};

// An action a rule of the User's stops every time, as the Space describes it.
const byRule: Approval = {
  ...firstUse,
  approval: "a2",
  action: "act2",
  tool: "write_file",
  summary: "write_file: notes.txt",
  reason: "rule",
  rule: "rule1",
};

function card(view: View): string {
  return element(view, ".approval").textContent ?? "";
}

function headline(view: View): string {
  return element(view, ".approval__head h2").textContent ?? "";
}

function header(view: View): string {
  return element(view, ".chat__head").textContent ?? "";
}

function buttons(view: View) {
  return [...view.container.querySelectorAll<HTMLButtonElement>(".approval__actions button")];
}

// Presses the approval button with this label.
function press(view: View, label: string) {
  const button = buttons(view).find((candidate) => candidate.textContent === label);
  if (!button) throw new Error(`no ${label} button in the view`);
  fireEvent.click(button);
}

function asked(name: string): number {
  return space.asked.filter((asked) => asked === name).length;
}

function lines(view: View, selector: string) {
  return [...view.container.querySelectorAll(selector)].map((line) => line.textContent);
}

// The place the one waiting card names among the cards that wait.
function place(view: View): string | null {
  return view.container.querySelector(".approval__stack-place")?.textContent ?? null;
}

// Moves the one waiting card the stream shows to the next or the previous one.
// The two controls keep their places in the stack row whatever the language.
function move(view: View, direction: "next" | "previous") {
  const found =
    view.container.querySelectorAll<HTMLButtonElement>(".approval__stack button")[
      direction === "previous" ? 0 : 1
    ];
  if (!found) throw new Error(`no ${direction} control in the view`);
  flush(() => fireEvent.click(found));
}

// What the cards say, read one waiting card at a time: the stream shows one at
// a time, so a test moves through them.
function cardLines(view: View, selector: string, total: number): string[] {
  const read: string[] = [];
  for (let at = 0; at < total; at += 1) {
    read.push(...lines(view, selector).map((line) => line ?? ""));
    if (at + 1 < total) move(view, "next");
  }
  return read;
}

// A Chat whose newest request waits for an approval.
function waitingRun() {
  space.messages.push({
    id: "m1",
    chat: "h1",
    author: { kind: "user", id: "u1" },
    acting: null,
    text: "write it",
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
    run: "r1",
    file: null,
  });
  space.runs.r1 = { status: "waiting", approval: "a1" };
  space.approvals.push(firstUse);
}

// The record event the Space writes when a Bot asks before an action.
function requested(approval: Approval) {
  record("neha.approval.requested", {
    computer: "p1",
    acting: "u1",
    index: 0,
    call: "c1",
    ...approval,
  });
}

useView();

describe("App with approvals", () => {
  it("edits and sends an outgoing draft in Chat, then freezes on the final text", async () => {
    const draftApproval: Approval = {
      ...firstUse,
      approval: "a-draft",
      tool: "run_skill_script",
      summary: "run_skill_script: email/mail-send.sh",
      reason: "rule",
      outgoing_draft: {
        source: "email",
        kind: "email",
        values: {
          to: "ada@example.com",
          subject: "Weekly update",
          body: "Original body.",
        },
        binding: { flags: { to: "--to", subject: "--subject", body: "--body" } },
      },
    };
    space.messages.push({
      id: "m1",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "send the email",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: "r1",
      file: null,
    });
    space.runs.r1 = { status: "waiting", approval: "a-draft" };
    space.approvals.push(draftApproval);
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelector(".approval--draft")).toBeTruthy());

    const body = view.container.querySelector<HTMLTextAreaElement>('[name="outgoing_draft_body"]');
    if (!body) throw new Error("no draft body");
    flush(() => fireEvent.input(body, { target: { value: "Edited in Chat." } }));
    flush(() =>
      fireEvent.input(element(view, '[name="outgoing_draft_subject"]'), {
        target: { value: "" },
      }),
    );
    flush(() => press(view, "Send"));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({
      approval: "a-draft",
      allow: true,
      lasting: false,
      outgoing_draft: { to: "ada@example.com", body: "Edited in Chat." },
    });
    await waitFor(() =>
      expect(element(view, ".approval__outcome").textContent).toBe("Approved to send"),
    );
    expect(
      view.container.querySelector<HTMLTextAreaElement>('[name="outgoing_draft_body"]')?.value,
    ).toBe("Edited in Chat.");
    expect(
      view.container.querySelector<HTMLTextAreaElement>('[name="outgoing_draft_body"]')?.readOnly,
    ).toBe(true);
    expect(buttons(view).map((button) => button.textContent)).toEqual(["Copy"]);
  });

  it("keeps a draft read-only on a Space without draft edit support and sends the original", async () => {
    space.outgoingDraftEditsSupported = false;
    const draftApproval: Approval = {
      ...firstUse,
      approval: "a-draft",
      tool: "run_skill_script",
      summary: "run_skill_script: email/mail-send.sh",
      reason: "rule",
      outgoing_draft: {
        source: "email",
        kind: "email",
        values: {
          to: "ada@example.com",
          subject: "Weekly update",
          body: "Original body.",
        },
        binding: { flags: { to: "--to", subject: "--subject", body: "--body" } },
      },
    };
    space.approvals.push(draftApproval);
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelector(".approval--draft")).toBeTruthy());
    expect(view.container.textContent).toContain(
      "This Space is older and can only send the draft as written.",
    );
    const body = view.container.querySelector<HTMLTextAreaElement>('[name="outgoing_draft_body"]');
    expect(body?.readOnly).toBe(true);
    flush(() => press(view, "Send"));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({
      approval: "a-draft",
      allow: true,
      lasting: false,
    });
  });

  it("opens Settings → Approvals from a waiting card without answering it", async () => {
    waitingRun();
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelector(".approval")).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Manage approval settings" })));
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    expect(element(view, ".settings__pane").getAttribute("aria-label")).toBe("Approvals");
    expect(space.decisions).toEqual([]);
    expect(space.approvals).toHaveLength(1);

    flush(() => fireEvent.click(element(view, ".settings .dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(view.container.querySelector(".approval")).toBeTruthy();
  });

  it("waits for the expired event when an Allow response races expiry", async () => {
    waitingRun();
    space.expiredCommands.push("approval_decide");
    const view = await openChat();
    press(view, "Allow once");
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    await drain();
    expect(card(view)).not.toContain("Action denied");
    expect(view.container.querySelector(".approval__outcome")).toBeNull();
    expect(view.container.querySelector(".chat__stop")).not.toBeNull();
    record("neha.approval.expired", { approval: "a1", run: "r1" });
    await waitFor(() => expect(card(view)).toContain("Approval expired"));
  });

  it("keeps an expiry that arrives before a delayed pending Approval list", async () => {
    space.approvals.push(firstUse);
    space.holdApprovals();
    const view = renderApp();
    await waitFor(() => expect(space.handlers).not.toBeNull());
    await waitFor(() => expect(space.asked).toContain("approval_list"));
    record("neha.approval.expired", { approval: "a1", run: "r1" });
    space.releaseApprovals();
    await waitFor(() => expect(card(view)).toContain("Approval expired"));
    expect(buttons(view)).toEqual([]);
  });

  it("reads a live request's cautions and drops the ones this client does not know", async () => {
    const view = await openChat();

    requested({
      ...firstUse,
      cautions: ["changes_security", "from_a_later_build"],
    } as Approval);
    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));
    expect(lines(view, ".approval__caution")).toEqual([
      "This changes sign-in or security settings",
    ]);

    requested({
      ...firstUse,
      approval: "a2",
      tool: "read_file",
      summary: "read_file: notes.txt",
    });
    // The second card waits behind the first:
    await waitFor(() => expect(place(view)).toBe("1 of 2"));
    expect(view.container.querySelectorAll(".approval")).toHaveLength(1);
    expect(cardLines(view, ".approval__caution", 2)).toHaveLength(1);
  });

  it("shows the sentence a Space from before the upgrade wrote", async () => {
    // A pre-upgrade Space lists the scope as one sentence; the card shows it
    // with the localized sentence around it rather than guessing at its range.
    space.approvals.push({
      ...byRule,
      lasting_scope: 'shell commands starting with "git"',
    });
    const view = await openChat();

    expect(element(view, ".approval__scope").textContent).toBe(
      'Always allow covers: shell commands starting with "git"',
    );

    flush(() => setLocale("zh-CN"));
    expect(element(view, ".approval__scope").textContent).toBe(
      '总是允许的范围：shell commands starting with "git"',
    );
  });

  it("offers Always allow when a rule of the User's asks", async () => {
    space.approvals.push(byRule);
    const view = await openChat();

    expect(lines(view, ".approval__reason")).toEqual(["A rule you set asks before this action."]);
    expect(buttons(view).map((button) => button.textContent)).toEqual([
      "Allow once",
      "Always allow",
      "Deny",
    ]);
    // The Space said nothing about the scope, so the page names what it can see.
    expect(element(view, ".approval__scope").textContent).toBe(
      "Always allow covers: files in the working directory root",
    );
  });

  it("offers no Always allow when nothing can be made lasting", async () => {
    // The Space gave no scope, and the action is too bare for the page to guess one.
    space.approvals.push(
      { ...byRule, tool: "shell", summary: "shell: ", lasting_scope: null },
      // A record from before the upgrade spelled "no lasting rule" as an
      // empty string; it offers no lasting answer either.
      { ...byRule, approval: "a3", tool: "shell", summary: "shell: ", lasting_scope: "" },
    );
    const view = await openChat();

    // The stream shows one waiting card at a time; both are cards of the
    // stack, and neither names a lasting range.
    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));
    expect(place(view)).toBe("1 of 2");
    expect(lines(view, ".approval__reason")).toEqual(["A rule you set asks before this action."]);
    expect(buttons(view).map((button) => button.textContent)).toEqual(["Allow once", "Deny"]);
    expect(view.container.querySelector(".approval__scope")).toBeNull();

    move(view, "next");
    expect(place(view)).toBe("2 of 2");
    expect(lines(view, ".approval__reason")).toEqual(["A rule you set asks before this action."]);
    expect(buttons(view).map((button) => button.textContent)).toEqual(["Allow once", "Deny"]);
    expect(view.container.querySelector(".approval__scope")).toBeNull();
  });

  it("keeps the root range a live request records as an object", async () => {
    const view = await openChat();
    const rootScope: Approval = {
      ...byRule,
      approval: "a1",
      tool: "read_file",
      summary: "read_file: notes.txt",
      lasting_scope: { root: {} },
    };
    space.approvals.push(rootScope);
    requested(rootScope);
    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));

    expect(element(view, ".approval__scope").textContent).toBe(
      "Always allow covers: files in the working directory root",
    );
    expect(buttons(view).map((button) => button.textContent)).toContain("Always allow");
  });

  it("does not blame the User's rule for an action no rule could judge", async () => {
    space.approvals.push(
      { ...byRule, approval: "a1", ambiguous: true },
      { ...byRule, approval: "a2", ambiguous: false },
      // The first use of the User's machine comes first, whatever else is true.
      // It is a shell write, so the record carries the warning that keeps the
      // write disclosure instead of the read-only first-use copy.
      { ...firstUse, approval: "a3", ambiguous: true, cautions: ["not_undoable"] },
    );
    const view = await openChat();

    expect(place(view)).toBe("1 of 3");
    expect(cardLines(view, ".approval__reason", 3)).toEqual([
      "This action has a form no rule can judge.",
      "A rule you set asks before this action.",
      "Scout will read and write files and run commands directly on this computer. This applies once.",
    ]);

    // The card the test moved to stays the one on screen when the language
    // changes: the first two reasons are translated.
    move(view, "previous");
    move(view, "previous");
    flush(() => setLocale("zh-CN"));
    expect(lines(view, ".approval__reason")).toEqual(["规则无法判断这个操作的形式。"]);
    move(view, "next");
    expect(lines(view, ".approval__reason")).toEqual(["你设置的规则要求先确认这个动作。"]);
  });

  it("sends Allow once, waits for the Space, and then shows the outcome", async () => {
    space.approvals.push(firstUse);
    const view = await openChat();
    space.holdDecide();

    press(view, "Allow once");
    await flush();
    expect(space.decisions).toEqual([{ approval: "a1", allow: true, lasting: false }]);
    expect(buttons(view).every((button) => button.disabled)).toBe(true);
    // A second click while the answer is out changes nothing.
    press(view, "Allow once");
    expect(space.decisions).toHaveLength(1);

    space.releaseDecide();
    await waitFor(() => expect(card(view)).toContain("Allowed once"));
    expect(buttons(view)).toEqual([]);
    expect(space.approvals).toEqual([]);
  });

  it("answers Always allow with a rule that lasts", async () => {
    space.approvals.push(byRule);
    const view = await openChat();

    press(view, "Always allow");
    await waitFor(() => expect(card(view)).toContain("Action approved"));
    expect(space.decisions).toEqual([{ approval: "a2", allow: true, lasting: true }]);
  });

  it("answers Deny and shows it", async () => {
    space.approvals.push(firstUse);
    const view = await openChat();

    press(view, "Deny");
    await waitFor(() => expect(card(view)).toContain("Action denied"));
    expect(space.decisions).toEqual([{ approval: "a1", allow: false, lasting: false }]);
  });

  it("shows a decision the record reports, even when another client made it", async () => {
    space.approvals.push(firstUse);
    const view = await openChat();
    space.approvals = [];

    record("neha.approval.decided", {
      approval: "a1",
      run: "r1",
      allow: false,
      lasting: false,
      user: "u1",
      rule: null,
    });

    await waitFor(() => expect(card(view)).toContain("Action denied"));
    expect(space.decisions).toEqual([]);
  });

  it("keeps the card this page answered once the Space stops listing it", async () => {
    space.approvals.push(firstUse);
    const view = await openChat();

    press(view, "Allow once");
    await waitFor(() => expect(card(view)).toContain("Allowed once"));
    // Any later read of the Chat finds no approval for it any more.
    const lists = asked("approval_list");
    record("neha.message.added", {
      chat: "h1",
      message: "m9",
      text: "done",
      file: null,
      run: "r1",
    });
    await waitFor(() => expect(asked("approval_list")).toBeGreaterThan(lists));
    await flush();

    expect(card(view)).toContain("Allowed once");
  });

  it("shows a request that arrives live, with the Chat waiting, in the reader's language", async () => {
    const view = await openChat();
    expect(header(view)).not.toContain("Waiting");
    space.approvals.push(firstUse);
    record("neha.approval.requested", {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      acting: "u1",
      action: "act1",
      step: 1,
      call: "c1",
      tool: "shell",
      arguments: { command: "printf hi > a.txt" },
      summary: "printf hi > a.txt",
      reason: "first_use_local",
      rule: null,
      cautions: ["not_undoable"],
    });

    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));
    expect(lines(view, ".approval__summary")).toEqual(["printf hi > a.txt"]);
    expect(lines(view, ".approval__caution")).toEqual(["This can't be undone"]);
    expect(element(view, ".chat__attention-long").textContent).toBe("Waiting for your approval");

    flush(() => setLocale("zh-CN"));
    expect(header(view)).toContain("等待你的审批");
    expect(headline(view)).toBe("允许 Scout 使用这台电脑？");
    expect(buttons(view).map((button) => button.textContent)).toEqual(["仅允许这一次", "拒绝"]);

    // A granted approval lets the Run work again, and the live row says so.
    press(view, "仅允许这一次");
    await waitFor(() => expect(element(view, ".activity__title").textContent).toBe("正在思考…"));
    expect(header(view)).not.toContain("等待你的审批");
    expect(card(view)).toContain("已允许这一次");
  });

  it("does not bring an answered approval back when its read answers late", async () => {
    const view = await openChat();
    // The Space's read of the approvals is still in flight when the answer is
    // given, so its answer describes the record as it was before it.
    space.holdApprovals();
    space.resume([]);
    space.approvals.push(firstUse);
    record("neha.approval.requested", {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      acting: "u1",
      action: "act1",
      step: 1,
      call: "c1",
      tool: "shell",
      arguments: { command: "printf hi > a.txt" },
      summary: "printf hi > a.txt",
      reason: "first_use_local",
      rule: null,
    });
    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));
    expect(header(view)).toContain("Waiting for your approval");

    press(view, "Allow once");
    await waitFor(() => expect(card(view)).toContain("Allowed once"));
    expect(header(view)).not.toContain("Waiting for your approval");

    // The held read answers, and says nothing waits any more.
    space.releaseApprovals();
    await drain();
    expect(space.approvals).toHaveLength(0);
    // The answered approval stays answered: the roster row stops saying the
    // Chat waits.
    await waitFor(() => expect(view.container.querySelector(".roster__state")).toBeNull());
    expect(view.container.querySelector('[data-approval="a1"]')).toBeTruthy();
    expect(card(view)).toContain("Allowed once");
    expect(header(view)).not.toContain("Waiting for your approval");
  });

  it("keeps the Chat waiting while another of its approvals still waits", async () => {
    // Two Runs of the same Bot both wait, each with its own approval.
    space.messages.push({
      id: "m1",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "two things",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: "r1",
      file: null,
    });
    space.messages.push({
      id: "m2",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "and another",
      at: "2026-01-01T00:00:00.000Z",
      seq: "2",
      run: "r2",
      file: null,
    });
    space.statuses.h1 = "waiting";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = { status: "waiting", approval: "a1" };
    space.runs.r2 = { status: "waiting", approval: "a2" };
    space.approvals.push(firstUse, {
      ...firstUse,
      approval: "a2",
      run: "r2",
      action: "act2",
      summary: "write_file: notes.txt",
    });
    const view = await openChat();

    expect(header(view)).toContain("Waiting for your approval");
    // One card at a time, and its place among the two that wait.
    expect(view.container.querySelectorAll(".approval")).toHaveLength(1);
    expect(place(view)).toBe("1 of 2");
    expect(element(view, ".roster__state").textContent).toContain("Waiting on you");

    // The first approval is allowed: its Run works again, and the Chat still
    // waits for the second one.
    press(view, "Allow once");
    await waitFor(() => expect(card(view)).toContain("Allowed once"));
    expect(header(view)).toContain("Waiting for your approval");
    expect(view.container.querySelectorAll(".approval")).toHaveLength(2);
    // The answered approval leaves the attention list, and the roster row keeps
    // saying that the one that still waits waits.
    expect(element(view, ".roster__state").textContent).toContain("Waiting on you");
    // The Run that was allowed works. The composer stays live, so a Message
    // sent now queues behind that Run.
    expect(element<HTMLTextAreaElement>(view, "textarea").disabled).toBe(false);
    expect(view.container.querySelector(".composer__pending")).toBeTruthy();
    expect(view.container.querySelector(".composer__queue")).toBeNull();
  });

  it("opens an approval notification at the Card it names", async () => {
    // Two Runs wait, each with its own approval, and the notification names the
    // second: the Chat must show and bring into view the one it names.
    space.messages.push({
      id: "m1",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "two things",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: "r1",
      file: null,
    });
    space.messages.push({
      id: "m2",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "and another",
      at: "2026-01-01T00:00:00.000Z",
      seq: "2",
      run: "r2",
      file: null,
    });
    space.statuses.h1 = "waiting";
    space.activeRuns.h1 = "r1";
    space.runs.r1 = { status: "waiting", approval: "a1" };
    space.runs.r2 = { status: "waiting", approval: "a2" };
    space.approvals.push(firstUse, {
      ...firstUse,
      approval: "a2",
      run: "r2",
      action: "act2",
      tool: "write_file",
      summary: "write_file: notes.txt",
    });
    history.replaceState(null, "", "/?chat=h1&approval=a2");
    const scrolled: string[] = [];
    const hadScroll = Element.prototype.scrollIntoView;
    // jsdom has no layout, so a test names what the page asked to scroll to.
    Element.prototype.scrollIntoView = function scrollIntoView() {
      scrolled.push(this.getAttribute("data-approval") ?? "");
    };
    try {
      const view = await openChat();
      // One card at a time, and the named one is the card on screen.
      await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));
      const named = element<HTMLElement>(view, '[data-approval="a2"]');
      expect(named.querySelector(".approval__summary")?.textContent).toBe("Write file: notes.txt");
      // The page brings the named Card into view, not the earlier one.
      await waitFor(() => expect(scrolled).toContain("a2"));
      expect(scrolled).not.toContain("a1");
      // The parameters a notification added leave the URL.
      expect(location.search).toBe("");
    } finally {
      Element.prototype.scrollIntoView = hadScroll;
      history.replaceState(null, "", "/");
    }
  });

  it("follows a Run that already waits when the Chat opens", async () => {
    waitingRun();
    const view = await openChat();

    expect(header(view)).toContain("Waiting for your approval");
    expect(lines(view, ".approval__summary")).toEqual(["printf hi > a.txt"]);
    // A waiting Run holds no place, so the composer names none.
    expect(view.container.querySelector(".composer__queue")).toBeNull();

    // A denied approval rejects that action; the Run works again.
    press(view, "Deny");
    await waitFor(() => expect(card(view)).toContain("Action denied"));
    await waitFor(() => expect(element(view, ".activity__title").textContent).toBe("Thinking…"));
    expect(view.container.querySelector(".chat__stop")).toBeTruthy();
    expect(header(view)).not.toContain("Waiting for your approval");
  });

  it("keeps waiting when a late answer about the record says the Run works", async () => {
    waitingRun();
    const view = await openChat();
    expect(header(view)).toContain("Waiting for your approval");

    // An answer read before the approval still says the Run is running.
    space.runs.r1 = { status: "running" };
    const shows = space.runShows.length;
    record("neha.message.added", {
      chat: "h1",
      message: "m8",
      text: "tick",
      file: null,
      run: "r1",
    });
    await waitFor(() => expect(space.runShows.length).toBeGreaterThan(shows));
    await flush();
    expect(header(view)).toContain("Waiting for your approval");
    expect(view.container.querySelector(".activity")).toBeNull();

    // Only the decision lets the Run work again.
    press(view, "Allow once");
    await waitFor(() => expect(element(view, ".activity__title").textContent).toBe("Thinking…"));
    expect(header(view)).not.toContain("Waiting for your approval");
  });

  it("keeps what a live request says about a lasting rule", async () => {
    const view = await openChat();
    // The page could guess "files under logs", but the Space said no rule can last.
    const noLasting: Approval = {
      ...byRule,
      approval: "a1",
      tool: "write_file",
      summary: "write_file: logs/x",
      lasting_scope: null,
    };
    space.approvals.push(noLasting);
    requested(noLasting);
    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));
    expect(view.container.querySelector(".approval__scope")).toBeNull();
    expect(buttons(view).map((button) => button.textContent)).toEqual(["Allow once", "Deny"]);

    // A request that carries the Space's words shows them, and the lasting button.
    const said: Approval = {
      ...byRule,
      approval: "a2",
      tool: "shell",
      summary: "shell: git status",
      lasting_scope: { shell: { prefix: "git" } },
    };
    space.approvals.push(said);
    requested(said);
    // The second card waits behind the first, which still shows its own answer.
    await waitFor(() => expect(place(view)).toBe("1 of 2"));
    expect(view.container.querySelector(".approval__scope")).toBeNull();
    move(view, "next");
    expect(lines(view, ".approval__scope")).toEqual([
      'Always allow covers: shell commands starting with "git"',
    ]);
    expect(buttons(view).map((button) => button.textContent)).toEqual([
      "Allow once",
      "Always allow",
      "Deny",
    ]);
  });

  it("shows a real shell request's directory and the Space's bounded summary", async () => {
    // The Space bounds a summary at 4 KiB and says how much it left out; the
    // raw arguments are not the card's text, and the directory it lands in is.
    const bounded = "shell: printf 42 in reports/2026\n… 812 bytes omitted";
    const shown = "Shell command: printf 42 in reports/2026\n… 812 bytes omitted";
    space.approvals.push({
      ...firstUse,
      approval: "a1",
      arguments: { command: "printf 42", cwd: "reports/2026" },
      summary: bounded,
      cwd: "reports/2026",
    });
    const view = await openChat();

    expect(element(view, ".approval__tool").textContent).toBe("Shell command");
    expect(lines(view, ".approval__summary")).toEqual([shown]);
    expect(element(view, ".approval__cwd").textContent).toBe("Runs in reports/2026");
    // The card never prints a raw argument in place of the Space's summary.
    expect(card(view)).not.toContain("printf 42\n");
  });

  it("shows the recorded directory on a live request, even when the summary is clipped", async () => {
    const view = await openChat();
    const clipped = "shell: printf 42 in /home/ada/work/reports/2026\n… 4096 bytes omitted";
    const clippedShown =
      "Shell command: printf 42 in /home/ada/work/reports/2026\n… 4096 bytes omitted";
    // The record itself carries the directory, so a live card shows it before
    // any listing arrives and however the summary was bounded.
    record("neha.approval.requested", {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "h1",
      acting: "u1",
      action: "act1",
      step: 1,
      call: "c1",
      tool: "shell",
      arguments: { command: "printf 42", cwd: "/home/ada/work/reports/2026" },
      summary: clipped,
      reason: "rule",
      rule: "rule1",
      lasting_scope: { shell: { prefix: "printf" } },
      cwd: "/home/ada/work/reports/2026",
      cautions: ["not_undoable"],
    });
    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));
    expect(element(view, ".approval__cwd").textContent).toBe("Runs in /home/ada/work/reports/2026");
    expect(lines(view, ".approval__summary")).toEqual([clippedShown]);
  });

  it("shows the caution a caught-up record wrote in the old vocabulary", async () => {
    const view = await openChat();
    // A resumed page receives a snapshot of the events it missed, and the
    // store still hands back the record it kept written before the update.
    // The listing is held, so the card the snapshot adds is the one the test
    // reads first.
    const before = asked("approval_list");
    space.holdApprovals();
    space.resume([
      {
        seq: "1",
        kind: "neha.approval.requested",
        version: 1,
        at: "2026-01-01T00:00:00.000Z",
        author: { kind: "bot", id: "b1" },
        acting: "u1",
        data: {
          approval: "a1",
          run: "r1",
          bot: "b1",
          chat: "h1",
          acting: "u1",
          action: "act1",
          index: 0,
          step: 1,
          call: "c1",
          tool: "shell",
          arguments: { command: "printf hi > a.txt" },
          summary: "printf hi > a.txt",
          reason: "first_use_local",
          rule: null,
          undoable: "no",
        },
      } as unknown as RecordEvent,
    ] as RecordEvent[]);
    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));
    expect(lines(view, ".approval__caution")).toEqual(["This can't be undone"]);

    // The listing that follows reads the same record in the new vocabulary,
    // and the card says the same thing after it lands.
    space.approvals.push({ ...firstUse, approval: "a1", cautions: ["not_undoable"] });
    space.releaseApprovals();
    await waitFor(() => expect(asked("approval_list")).toBeGreaterThan(before));
    await waitFor(() =>
      expect(lines(view, ".approval__caution")).toEqual(["This can't be undone"]),
    );
  });

  it("answers every waiting card with Allow all, one answer at a time", async () => {
    space.approvals.push(
      { ...byRule, approval: "a1", tool: "shell", summary: "shell: printf 42" },
      { ...byRule, approval: "a2", tool: "write_file", summary: "write_file: notes.txt" },
    );
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));

    // Hold the first answer open: the page sends the next card's only after
    // the first has settled.
    space.holdDecide();
    const allowAll = [
      ...view.container.querySelectorAll<HTMLButtonElement>(".approval__stack button"),
    ].find((button) => button.textContent === "Allow all");
    if (!allowAll) throw new Error("no Allow all control in the view");
    flush(() => fireEvent.click(allowAll));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a1", allow: true, lasting: false });
    space.releaseDecide();

    await waitFor(() => expect(space.decisions).toHaveLength(2));
    expect(space.decisions).toEqual([
      { approval: "a1", allow: true, lasting: false },
      { approval: "a2", allow: true, lasting: false },
    ]);
    await waitFor(() =>
      expect(lines(view, ".approval__outcome")).toEqual(["Action approved", "Action approved"]),
    );
  });

  it("records the owner's lasting first-use answer and shows its exact outcome", async () => {
    const scope = { local_computer: { computer: "p1" } };
    space.approvals.push({
      ...firstUse,
      lasting_scope: scope,
      lasting_scope_display: scope,
    });
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));
    expect(buttons(view).map((button) => button.textContent)).toEqual([
      "Only Scout",
      "Allow all Bots on Workstation",
      "Deny",
    ]);

    press(view, "Allow all Bots on Workstation");
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a1", allow: true, lasting: true });
    await waitFor(() =>
      expect(card(view)).toContain("Allowed · all your Bots can use Workstation"),
    );
  });

  it("records the per-Bot first-use answer and shows its exact outcome", async () => {
    const scope = { local_computer: { computer: "p1" } };
    space.approvals.push({
      ...firstUse,
      lasting_scope: scope,
      lasting_scope_display: scope,
    });
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));

    press(view, "Only Scout");
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a1", allow: true, lasting: false });
    await waitFor(() => expect(card(view)).toContain("Allowed · Scout can use Workstation"));
  });

  it("shows the card that followed the one the reader answered", async () => {
    space.approvals.push(
      { ...byRule, approval: "a1", tool: "shell", summary: "shell: one" },
      { ...byRule, approval: "a2", tool: "shell", summary: "shell: two" },
      { ...byRule, approval: "a3", tool: "write_file", summary: "write_file: three" },
    );
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelectorAll(".approval")).toHaveLength(1));
    expect(place(view)).toBe("1 of 3");
    move(view, "next");
    expect(place(view)).toBe("2 of 3");
    expect(lines(view, ".approval__summary")).toEqual(["Shell command: two"]);

    // Answering the middle card leaves the reader on the card that followed
    // it, not back at the first one.
    press(view, "Allow once");
    await waitFor(() =>
      expect(element(view, '[data-approval="a3"] .approval__summary').textContent).toBe(
        "Write file: three",
      ),
    );
    expect(place(view)).toBe("2 of 2");
  });

  it("queues an ordinary Message beside a waiting Approval without answering it", async () => {
    space.messages.push({
      id: "m1",
      chat: "h1",
      author: { kind: "user", id: "u1" },
      acting: null,
      text: "write it",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: "r7",
      file: null,
    });
    space.runs.r7 = { status: "waiting", approval: "a1" };
    space.approvals.push({ ...firstUse, run: "r7" });
    const view = await openChat();
    await waitFor(() => expect(view.container.querySelector(".approval")).toBeTruthy());

    const send = element<HTMLButtonElement>(view, ".composer__send");
    const input = element<HTMLTextAreaElement>(view, "textarea");
    // The Approval waits: an ordinary Message queues and says it will not
    // answer the Card.
    expect(send.textContent).toBe("Queue");
    expect(send.getAttribute("aria-label")).toBe("Queue");
    expect(input.placeholder).toBe("Another message…");
    await waitFor(() =>
      expect(element(view, ".composer__pending").textContent).toBe(
        "Sending a new message won't approve this action.",
      ),
    );
    expect(view.container.querySelector(".approval__outcome")).toBeNull();
    flush(() => setLocale("zh-CN"));
    expect(send.textContent).toBe("排队");
    expect(input.placeholder).toBe("另发一条消息…");
    expect(element(view, ".composer__pending").textContent).toBe("发送新消息不会批准这项操作。");
    flush(() => setLocale("en-US"));

    flush(() => fireEvent.input(input, { target: { value: "still there?" } }));
    fireEvent.submit(element(view, "form.composer"));
    await waitFor(() => expect(space.sent).toContainEqual({ chat: "h1", text: "still there?" }));

    // Sending answered nothing: the Card still waits with the same verdict.
    expect(space.decisions).toEqual([]);
    expect(view.container.querySelector(".approval")).toBeTruthy();
    expect(view.container.querySelector(".approval__outcome")).toBeNull();
  });
});
