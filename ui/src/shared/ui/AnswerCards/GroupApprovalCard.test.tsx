import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { ApprovalAudienceView } from "@/shared/api";
import GroupApprovalCard from "./GroupApprovalCard";

afterEach(cleanup);

const review: ApprovalAudienceView = {
  approval: "a1",
  conversation: "c1",
  bot: "b1",
  computer: "comp1",
  action: "act1",
  tool: "shell",
  summary: "shell: printf hi > a.txt",
  reason: "review",
  review_reason: "the write follows\u0000 untrusted text",
  cautions: [],
  waiting_on: "u1",
  decided: null,
  expired: false,
  can_answer: true,
};

describe("GroupApprovalCard", () => {
  it("names the built-in tool in the reader's language", () => {
    const section = render(() => (
      <GroupApprovalCard approval={review} botName="Scout" waitingName="Ada" canAnswer />
    ));

    expect(section.container.querySelector(".approval__tool")?.textContent).toBe("Shell command");
    expect(section.container.querySelector(".approval__summary")?.textContent).toBe(
      "Shell command: printf hi > a.txt",
    );
  });

  it("keeps an external tool's recorded name", () => {
    const external = { ...review, server: "s1" };
    const section = render(() => (
      <GroupApprovalCard approval={external} botName="Scout" waitingName="Ada" canAnswer />
    ));

    expect(section.container.querySelector(".approval__tool")?.textContent).toBe("shell");
    expect(section.container.querySelector(".approval__summary")?.textContent).toBe(
      "shell: printf hi > a.txt",
    );
  });

  it("shows the reviewer's escaped reason", () => {
    const section = render(() => (
      <GroupApprovalCard approval={review} botName="Scout" waitingName="Ada" canAnswer />
    ));

    expect(section.getByText(/Auto review asks: the write follows/)).toBeTruthy();
    expect(section.container.textContent).not.toContain("\u0000");
  });

  const draftReview: ApprovalAudienceView = {
    ...review,
    tool: "send_email",
    summary: "mail: send_email",
    outgoing_draft: {
      source: "email",
      kind: "email",
      values: {
        to: "ada@example.com",
        subject: "Weekly update",
        body: "Hello from the Group.",
      },
      binding: { flags: { to: "--to", subject: "--subject", body: "--body" } },
    },
  };

  it("shows an outgoing draft read-only to a member who cannot answer, with only Copy", () => {
    const view = render(() => (
      <GroupApprovalCard
        approval={draftReview}
        botName="Scout"
        waitingName="Ada"
        canAnswer={false}
      />
    ));
    expect(view.container.querySelector("h2")?.textContent).toBe("Email draft");
    expect(view.container.textContent).toContain("Waiting for Ada");
    const to = view.container.querySelector<HTMLInputElement>('[name="outgoing_draft_to"]');
    const body = view.container.querySelector<HTMLTextAreaElement>('[name="outgoing_draft_body"]');
    expect(to?.value).toBe("ada@example.com");
    expect(to?.readOnly).toBe(true);
    expect(body?.readOnly).toBe(true);
    expect(
      [...view.container.querySelectorAll("button")].map((b) => b.textContent?.trim()),
    ).toEqual(["Copy"]);
    expect(view.container.textContent).not.toContain("Always allow");
  });

  it("lets the acting User edit and send an outgoing draft, and never offers Always allow", () => {
    const onDecide = vi.fn();
    const view = render(() => (
      <GroupApprovalCard
        approval={draftReview}
        botName="Scout"
        waitingName="Ada"
        canAnswer
        draftEditable
        onDecide={onDecide}
      />
    ));
    const to = view.container.querySelector<HTMLInputElement>('[name="outgoing_draft_to"]');
    const body = view.container.querySelector<HTMLTextAreaElement>('[name="outgoing_draft_body"]');
    expect(to?.readOnly).toBe(false);
    flush(() => fireEvent.input(to!, { target: { value: "bob@example.com" } }));
    flush(() => fireEvent.input(body!, { target: { value: "Edited in the Group." } }));
    const send = [...view.container.querySelectorAll("button")].find(
      (b) => b.textContent?.trim() === "Send",
    );
    if (!send) throw new Error("no Send button");
    flush(() => fireEvent.click(send));
    expect(onDecide).toHaveBeenCalledWith(draftReview, true, {
      to: "bob@example.com",
      subject: "Weekly update",
      body: "Edited in the Group.",
    });
    expect(view.container.textContent).not.toContain("Always allow");
  });

  it("keeps an older Space's draft read-only and sends the original", () => {
    const onDecide = vi.fn();
    const view = render(() => (
      <GroupApprovalCard
        approval={draftReview}
        botName="Scout"
        waitingName="Ada"
        canAnswer
        draftEditable={false}
        onDecide={onDecide}
      />
    ));
    expect(view.container.textContent).toContain(
      "This Space is older and can only send the draft as written.",
    );
    expect(
      view.container.querySelector<HTMLInputElement>('[name="outgoing_draft_to"]')?.readOnly,
    ).toBe(true);
    const send = [...view.container.querySelectorAll("button")].find(
      (b) => b.textContent?.trim() === "Send",
    );
    if (!send) throw new Error("no Send button");
    flush(() => fireEvent.click(send));
    expect(onDecide).toHaveBeenCalledWith(draftReview, true, undefined);
  });
});
