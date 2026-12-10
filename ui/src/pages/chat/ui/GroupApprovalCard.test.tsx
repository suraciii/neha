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
  it("shows the reviewer's escaped reason", () => {
    const section = render(() => (
      <GroupApprovalCard approval={review} botName="Scout" waitingName="Ada" canAnswer />
    ));

    expect(section.getByText(/Auto review asks: the write follows/)).toBeTruthy();
    expect(section.container.textContent).not.toContain("\u0000");
  });
});
