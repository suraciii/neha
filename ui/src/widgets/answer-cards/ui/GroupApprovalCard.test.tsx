import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { ApprovalAudienceView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { APPROVAL_EXPAND_DETAILS_KEY } from "@/shared/lib/chat";
import GroupApprovalCard from "./GroupApprovalCard";

afterEach(() => {
  cleanup();
  localStorage.removeItem(APPROVAL_EXPAND_DETAILS_KEY);
  flush(() => setLocale("en-US"));
});

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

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

// A routine Group ask: a rule-asked shell command with a model-authored
// intent in the scrubbed arguments, no caution, and no boundary reason.
const routine: ApprovalAudienceView = {
  ...review,
  approval: "a2",
  action: "act2",
  arguments: { command: "rm -rf build/cache", summary: "清理旧构建缓存" },
  summary: "shell: rm -rf build/cache",
  reason: "rule",
  review_reason: undefined,
  cautions: [],
  cwd: "projects/web",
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

  it("says when Auto review had no model and switched to human confirmation", () => {
    const unavailable = {
      ...review,
      review_unavailable: true,
    } as unknown as ApprovalAudienceView;
    const section = render(() => (
      <GroupApprovalCard approval={unavailable} botName="Scout" waitingName="Ada" canAnswer />
    ));

    expect(section.container.textContent).toContain(
      "Review model unavailable — switched to human confirmation",
    );
  });

  it("shows the Bot note and folds a low-risk command until asked, remembering the choice", () => {
    localStorage.removeItem(APPROVAL_EXPAND_DETAILS_KEY);
    const section = render(() => (
      <GroupApprovalCard approval={routine} botName="Scout" waitingName="Ada" canAnswer />
    ));

    expect(element(section.container, ".approval__intent-label").textContent).toBe("Bot note");
    expect(element(section.container, ".approval__intent-text").textContent).toBe("清理旧构建缓存");
    expect(element(section.container, ".approval__cwd").textContent).toBe("Runs in projects/web");
    const summary = () => element<HTMLPreElement>(section.container, ".approval__summary");
    expect(summary().className).toContain("approval__summary--collapsed");
    expect(summary().textContent).toBe("Shell command: rm -rf build/cache");
    const toggle = () => element<HTMLButtonElement>(section.container, ".approval__toggle");
    expect(toggle().textContent).toBe("Show command");
    expect(toggle().getAttribute("aria-expanded")).toBe("false");

    flush(() => fireEvent.click(toggle()));
    expect(summary().className).not.toContain("approval__summary--collapsed");
    expect(toggle().textContent).toBe("Show less");
    expect(toggle().getAttribute("aria-expanded")).toBe("true");
    expect(localStorage.getItem(APPROVAL_EXPAND_DETAILS_KEY)).toBe("true");

    // The browser preference opens the next low-risk Group card too.
    section.unmount();
    const next = render(() => (
      <GroupApprovalCard
        approval={{ ...routine, approval: "a3" }}
        botName="Scout"
        waitingName="Ada"
        canAnswer
      />
    ));
    expect(element(next.container, ".approval__summary").className).not.toContain(
      "approval__summary--collapsed",
    );
    expect(element(next.container, ".approval__toggle").textContent).toBe("Show less");
  });

  it("forces the real command open on high-risk Group cards despite the preference", () => {
    localStorage.setItem(APPROVAL_EXPAND_DETAILS_KEY, "false");
    const risky: ApprovalAudienceView[] = [
      { ...routine, approval: "a-caution", cautions: ["not_undoable"] },
      // The Space's flag alone forces the command open: a rule-reasoned card
      // whose form defeated the rules is not a routine ask.
      { ...routine, approval: "a-ambiguous", ambiguous: true },
      ...(
        [
          "cross_computer_pivot",
          "ssh_action",
          "first_use_local",
          "first_app_control",
          "space_management",
        ] as const
      ).map((reason) => ({ ...routine, approval: `a-${reason}`, reason })),
      { ...routine, approval: "a-no-intent", arguments: { command: "rm -rf build/cache" } },
      {
        ...routine,
        approval: "a-fallback",
        arguments: { command: "rm -rf build/cache", summary: "git status" },
      },
      review,
    ];
    for (const approval of risky) {
      const section = render(() => (
        <GroupApprovalCard approval={approval} botName="Scout" waitingName="Ada" canAnswer />
      ));
      const pre = element(section.container, ".approval__summary");
      expect(pre.className, approval.approval).not.toContain("approval__summary--collapsed");
      expect(section.container.querySelector(".approval__toggle"), approval.approval).toBeNull();
      section.unmount();
    }
  });

  it("escapes control characters in the Bot note and localizes it in Chinese", async () => {
    const escaped = render(() => (
      <GroupApprovalCard
        approval={{ ...routine, arguments: { summary: "检查\u202e部署\n配置" } }}
        botName="Scout"
        waitingName="Ada"
        canAnswer
      />
    ));
    expect(element(escaped.container, ".approval__intent-text").textContent).toBe(
      "检查\\u{202e}部署 配置",
    );
    expect(escaped.container.textContent).not.toContain("\u202e");
    escaped.unmount();

    flush(() => setLocale("zh-CN"));
    const section = render(() => (
      <GroupApprovalCard approval={routine} botName="Scout" waitingName="Ada" canAnswer />
    ));
    await waitFor(() =>
      expect(element(section.container, ".approval__intent-label").textContent).toBe("Bot 说明"),
    );
    expect(element(section.container, ".approval__toggle").textContent).toBe("查看具体命令");
    flush(() => fireEvent.click(element(section.container, ".approval__toggle")));
    expect(element(section.container, ".approval__toggle").textContent).toBe("收起");
    expect(section.container.textContent).not.toContain("计算机");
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
      [...view.container.querySelectorAll("button")].map(
        (b) => b.textContent?.trim() || b.getAttribute("aria-label"),
      ),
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
