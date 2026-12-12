import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, describe, expect, it } from "vitest";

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
});
