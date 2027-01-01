import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { ApprovalAudienceView, Computer } from "@/shared/api";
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

// A routine Group ask: a rule-asked non-destructive shell command with a
// model-authored intent in the scrubbed arguments, no high-risk caution, and
// no boundary reason.
const routine: ApprovalAudienceView = {
  ...review,
  approval: "a2",
  action: "act2",
  arguments: { command: "npm test", summary: "运行单元测试" },
  summary: "shell: npm test",
  reason: "rule",
  review_reason: undefined,
  cautions: [],
  cwd: "projects/web",
};

const destructive: ApprovalAudienceView = {
  ...routine,
  approval: "a2-rm",
  action: "act2-rm",
  arguments: { command: "rm -rf build/cache", summary: "清理旧构建缓存" },
  summary: "shell: rm -rf build/cache",
};

describe("GroupApprovalCard", () => {
  it("renders a historical Windows permission card as a desktop lock", () => {
    const windowsPc: Computer = {
      id: "win-io",
      owner: "u1",
      kind: "local",
      online: true,
      working_dir: "C:\\Users\\ada",
      name: "IO",
      sharing: "exclusive",
      space: false,
      screen: true,
      app_control: false,
      permissions: [{ kind: "accessibility", state: "denied" }],
      asleep: false,
      starting: false,
      supports_grants: true,
      supports_full_access: false,
      supports_cwd: true,
      path_style: "windows",
    };
    const permission: ApprovalAudienceView = {
      ...review,
      approval: "a-win-perm",
      action: "act-win-perm",
      tool: "app_act",
      summary: "app_act: click",
      reason: "computer_permission",
      computer: "win-io",
      arguments: {},
      cautions: [],
      review_reason: undefined,
    };
    const view = render(() => (
      <GroupApprovalCard
        approval={permission}
        botName="Scout"
        waitingName="Ada"
        canAnswer
        computers={[windowsPc]}
      />
    ));
    expect(view.getByRole("heading", { level: 2 }).textContent).toBe("IO is locked");
    expect(
      view.getByText(
        "IO is locked. Unlock and sign in to its desktop; no permission setting is needed.",
      ),
    ).toBeTruthy();
    expect(view.container.querySelector("[data-permission]")?.textContent).toBe(
      "Desktop session: Locked",
    );
    expect(view.getByRole("button", { name: "Continue" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Not now" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Open system permission guide" })).toBeNull();
    view.unmount();

    const unlockedView = render(() => (
      <GroupApprovalCard
        approval={permission}
        botName="Scout"
        waitingName="Ada"
        canAnswer
        computers={[{ ...windowsPc, permissions: [{ kind: "accessibility", state: "granted" }] }]}
      />
    ));
    expect(unlockedView.getByText("IO is unlocked. Select Continue to proceed.")).toBeTruthy();
    expect(unlockedView.container.querySelector("[data-permission]")?.textContent).toBe(
      "Desktop session: Active",
    );
    unlockedView.unmount();

    const settled = render(() => (
      <GroupApprovalCard
        approval={{ ...permission, decided: true }}
        botName="Scout"
        waitingName="Ada"
        computers={[windowsPc]}
      />
    ));
    expect(settled.getByText("Continued")).toBeTruthy();
    settled.unmount();
  });

  it("hides the permission guide button for Linux AT-SPI", () => {
    const linuxPc: Computer = {
      id: "linux-desk",
      owner: "u1",
      kind: "local",
      online: true,
      working_dir: "/home/ada",
      name: "Desk Linux",
      sharing: "exclusive",
      space: false,
      screen: true,
      app_control: false,
      permissions: [{ kind: "atspi", state: "denied" }],
      asleep: false,
      starting: false,
      supports_grants: true,
      supports_full_access: false,
      supports_cwd: true,
      path_style: "posix",
    };
    const permission: ApprovalAudienceView = {
      ...review,
      approval: "a-linux-perm",
      action: "act-linux-perm",
      tool: "app_act",
      summary: "app_act: click",
      reason: "computer_permission",
      computer: "linux-desk",
      arguments: {},
      cautions: [],
      review_reason: undefined,
    };
    const view = render(() => (
      <GroupApprovalCard
        approval={permission}
        botName="Scout"
        waitingName="Ada"
        canAnswer
        computers={[linuxPc]}
      />
    ));
    expect(view.container.querySelector("[data-permission]")?.textContent).toBe(
      "Accessibility: Not enabled",
    );
    expect(view.queryByRole("button", { name: "Open system permission guide" })).toBeNull();
  });

  it("names the app on access and foreground cards without exposing the raw tool summary", () => {
    for (const reason of ["app_access", "app_foreground"] as const) {
      const app: ApprovalAudienceView = {
        ...review,
        reason,
        tool: "app_act",
        summary: "app_act: activate",
        review_reason: undefined,
        app: {
          app_id: "com.apple.Safari",
          app_name: "Safari",
          window_title: "Release notes",
          also_allow_local: false,
        },
      };
      const view = render(() => (
        <GroupApprovalCard approval={app} botName="Scout" waitingName="Ada" canAnswer />
      ));
      expect(view.getByRole("heading", { level: 2 }).textContent).toBe(
        reason === "app_access" ? "Allow Safari" : "Bring Safari to the front",
      );
      expect(view.container.textContent).not.toContain("app_act: activate");
      if (reason === "app_access") {
        expect(view.getByRole("button", { name: "Allow once" })).toBeTruthy();
        expect(view.getByRole("button", { name: "Deny" })).toBeTruthy();
      } else {
        expect(view.getByRole("button", { name: "Bring to front and continue" })).toBeTruthy();
        expect(view.getByRole("button", { name: "I'll do it myself" })).toBeTruthy();
      }
      view.unmount();
    }
  });

  it("lets the machine owner give a lasting app grant from a shared card", () => {
    const decisions: Array<[boolean, boolean | undefined]> = [];
    const lasting = {
      app_grant: {
        computer: "c1",
        app_id: "com.apple.Safari",
        app_name: "Safari",
        allow_foreground: false,
        also_allow_local: false,
      },
    } as unknown as ApprovalAudienceView["lasting_scope"];
    for (const reason of ["app_access", "app_foreground"] as const) {
      decisions.length = 0;
      const app: ApprovalAudienceView = {
        ...review,
        reason,
        tool: "app_act",
        app: {
          app_id: "com.apple.Safari",
          app_name: "Safari",
          window_title: "Release notes",
          also_allow_local: false,
        },
        lasting_scope: lasting,
        can_last: true,
      };
      const view = render(() => (
        <GroupApprovalCard
          approval={app}
          botName="Scout"
          waitingName="Ada"
          canAnswer
          onDecide={(_approval, allow, _draft, lastingAnswer) => {
            decisions.push([allow, lastingAnswer]);
          }}
        />
      ));
      if (reason === "app_access") {
        view.getByRole("button", { name: "Allow this app" }).click();
        expect(decisions).toEqual([[true, true]]);
        decisions.length = 0;
        view.getByRole("button", { name: "Allow once" }).click();
        expect(decisions).toEqual([[true, false]]);
        view.getByRole("button", { name: "Deny" }).click();
        expect(decisions.at(-1)).toEqual([false, undefined]);
      } else {
        view.getByRole("button", { name: "Bring to front and continue" }).click();
        expect(decisions).toEqual([[true, false]]);
        decisions.length = 0;
        view.getByRole("button", { name: "Allow this app in front" }).click();
        expect(decisions).toEqual([[true, true]]);
        view.getByRole("button", { name: "I'll do it myself" }).click();
        expect(decisions.at(-1)).toEqual([false, undefined]);
      }
      view.unmount();
    }
  });

  it("draws no L1 wait notice and distinguishes cover, owner, manager, and ordinary L3 notices", () => {
    const base: ApprovalAudienceView = { ...review, waiting_on: "u2", can_answer: true };
    const direct = render(() => (
      <GroupApprovalCard
        approval={{ ...base, direct: true }}
        botName="Scout"
        waitingName="Grace"
        viewer="u1"
        canAnswer
      />
    ));
    expect(direct.container.textContent).not.toContain("Waiting for Grace");
    expect(direct.getByRole("button", { name: "Allow once" })).toBeTruthy();
    cleanup();

    const cover = render(() => (
      <GroupApprovalCard
        approval={{ ...base, direct: false }}
        botName="Scout"
        waitingName="Grace"
        viewer="u1"
        canAnswer
      />
    ));
    expect(cover.container.textContent).toContain(
      "Waiting for Grace to approve — you can also respond",
    );
    expect(cover.getByRole("button", { name: "Allow once" })).toBeTruthy();
    cleanup();

    const owner = render(() => (
      <GroupApprovalCard
        approval={{ ...base, direct: false, can_answer: false, owner_only: true }}
        botName="Scout"
        waitingName="Grace"
        viewer="u1"
      />
    ));
    expect(owner.container.textContent).toContain(
      "Waiting for Grace to approve (computer owner only)",
    );
    expect(owner.queryByRole("button", { name: "Allow once" })).toBeNull();
    cleanup();

    const manager = render(() => (
      <GroupApprovalCard
        approval={{
          ...base,
          direct: false,
          can_answer: false,
          reason: "space_management",
        }}
        botName="Scout"
        waitingName="Grace"
        viewer="u1"
      />
    ));
    expect(manager.container.textContent).toContain(
      "Waiting for Grace to approve (requester or owner only)",
    );
    cleanup();

    const waiting = render(() => (
      <GroupApprovalCard
        approval={{ ...base, direct: false, can_answer: false, reason: "rule" }}
        botName="Scout"
        waitingName="Grace"
        viewer="u1"
      />
    ));
    expect(waiting.container.textContent).toContain("Waiting for Grace to approve");
    expect(waiting.container.textContent).not.toContain("you can also respond");
    expect(waiting.container.textContent).not.toContain("only)");
  });

  it("shows a concise fact row and deduplicated detail block", () => {
    const section = render(() => (
      <GroupApprovalCard approval={review} botName="Scout" waitingName="Ada" canAnswer />
    ));

    expect(section.container.querySelector(".approval__fact")?.textContent).toBe("Run command");
    expect(section.container.querySelector(".approval__summary")?.textContent).toBe(
      "printf hi > a.txt",
    );
  });

  it("keeps an external tool's recorded name", () => {
    const external = { ...review, server: "s1", summary: "docs: shell: printf hi > a.txt" };
    const section = render(() => (
      <GroupApprovalCard approval={external} botName="Scout" waitingName="Ada" canAnswer />
    ));

    expect(section.container.querySelector(".approval__fact")?.textContent).toBe("docs · shell");
    expect(section.container.querySelector(".approval__summary")?.textContent).toBe(
      "docs: shell: printf hi > a.txt",
    );
  });

  it("shows the reviewer's escaped reason directly", () => {
    const section = render(() => (
      <GroupApprovalCard approval={review} botName="Scout" waitingName="Ada" canAnswer />
    ));

    expect(section.getByText(/the write follows/)).toBeTruthy();
    expect(section.container.textContent).not.toContain("\u0000");
  });

  it("says concisely when no review model is available", () => {
    const unavailable = {
      ...review,
      review_unavailable: true,
    } as unknown as ApprovalAudienceView;
    const section = render(() => (
      <GroupApprovalCard approval={unavailable} botName="Scout" waitingName="Ada" canAnswer />
    ));

    expect(section.container.textContent).toContain(
      "No review model is available, so this step needs your confirmation.",
    );
  });

  it("keeps the system headline with an attributed quote and opens shared details by default", () => {
    localStorage.removeItem(APPROVAL_EXPAND_DETAILS_KEY);
    const section = render(() => (
      <GroupApprovalCard approval={routine} botName="Scout" waitingName="Ada" canAnswer />
    ));

    expect(section.container.querySelector(".approval__intent-label")).toBeNull();
    expect(element(section.container, ".approval__head h2").textContent).toBe(
      "Scout asks to use Shell command",
    );
    expect(element(section.container, ".approval__quote").textContent).toBe("运行单元测试");
    expect(element(section.container, ".approval__fact").textContent).toBe(
      "npm test · projects / web",
    );
    const details = () => element<HTMLDivElement>(section.container, ".approval__details");
    const summary = () => element<HTMLPreElement>(section.container, ".approval__summary");
    expect(details().className).not.toContain("approval__details--collapsed");
    expect(summary().textContent).toBe("npm test");
    const toggle = () => element<HTMLButtonElement>(section.container, ".approval__toggle");
    expect(toggle().textContent).toBe("Show less");
    expect(toggle().getAttribute("aria-expanded")).toBe("true");

    flush(() => fireEvent.click(toggle()));
    expect(element(section.container, ".approval__details").className).toContain(
      "approval__details--collapsed",
    );
    expect(toggle().textContent).toBe("View details");
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
  });

  it("keeps destructive and opaque Group cards open by default, escapes cwd, and shows cautions in settled details", () => {
    localStorage.setItem(APPROVAL_EXPAND_DETAILS_KEY, "false");
    const danger = render(() => (
      <GroupApprovalCard approval={destructive} botName="Scout" waitingName="Ada" canAnswer />
    ));
    expect(element(danger.container, ".approval__head h2").textContent).toBe(
      "Scout asks to use Shell command",
    );
    expect(element(danger.container, ".approval__quote").textContent).toBe("清理旧构建缓存");
    expect(element(danger.container, ".approval__details").className).not.toContain(
      "approval__details--collapsed",
    );
    danger.unmount();

    const opaque = render(() => (
      <GroupApprovalCard
        approval={{ ...review, cwd: "/Users/ada/.neha/local/uuid-1" }}
        botName="Scout"
        waitingName="Ada"
        canAnswer
      />
    ));
    expect(element(opaque.container, ".approval__details").className).not.toContain(
      "approval__details--collapsed",
    );
    expect(element(opaque.container, ".approval__fact").textContent).toBe("Run command");
    expect(element(opaque.container, ".approval__cwd").textContent).toBe(
      "Runs in /Users/ada/.neha/local/uuid-1",
    );
    opaque.unmount();

    const settled = render(() => (
      <GroupApprovalCard
        approval={{ ...destructive, decided: true, cwd: "projects/\u202eweb" }}
        botName="Scout"
        waitingName="Ada"
        canAnswer={false}
      />
    ));
    expect(settled.container.querySelector(".approval--settled")).not.toBeNull();
    expect(element(settled.container, ".approval__outcome").textContent).toBe("Action approved");
    expect(element(settled.container, ".approval__settled-title").textContent).toBe(
      "清理旧构建缓存",
    );
    expect(settled.container.querySelector(".approval__summary")).toBeNull();
    flush(() => fireEvent.click(element(settled.container, ".approval__toggle")));
    expect(element(settled.container, ".approval__summary").textContent).toBe("rm -rf build/cache");
    expect(element(settled.container, ".approval__cwd").textContent).toBe(
      "Runs in projects/\\u{202e}web",
    );
    expect(settled.container.querySelector(".approval__caution")?.textContent).toBe(
      "Deletes files",
    );
  });

  it("escapes control characters in the attributed quote and localizes in Chinese", async () => {
    const escaped = render(() => (
      <GroupApprovalCard
        approval={{
          ...routine,
          arguments: { command: "npm test", summary: "检查\u202e部署\n配置" },
          cwd: "projects/\u202eweb",
        }}
        botName="Scout"
        waitingName="Ada"
        canAnswer
      />
    ));
    expect(element(escaped.container, ".approval__quote").textContent).toBe(
      "检查\\u{202e}部署 配置",
    );
    expect(escaped.container.textContent).not.toContain("\u202e");
    escaped.unmount();

    flush(() => setLocale("zh-CN"));
    const section = render(() => (
      <GroupApprovalCard approval={routine} botName="Scout" waitingName="Ada" canAnswer />
    ));
    await waitFor(() =>
      expect(element(section.container, ".approval__quote").textContent).toBe("运行单元测试"),
    );
    expect(element(section.container, ".approval__toggle").textContent).toBe("收起");
    flush(() => fireEvent.click(element(section.container, ".approval__toggle")));
    expect(element(section.container, ".approval__toggle").textContent).toBe("查看详情");
    expect(section.container.textContent).not.toContain("计算机");
  });

  it("shows the unencrypted-page warning with an escaped host in waiting and settled Group cards", () => {
    const browserFill: ApprovalAudienceView = {
      ...review,
      approval: "a-http-fill",
      action: "act-http-fill",
      tool: "browser_act",
      arguments: {
        actions: [{ kind: "fill_secret", target: "@e2", entry: "site-login", field: "password" }],
      },
      summary: "",
      reason: "review",
      review_reason: undefined,
      http_fill_origin: "http://127.0.0.1:8080",
    };
    const warning =
      "This page (127.0.0.1:8080) uses an unencrypted HTTP connection. Others on the network may see what is filled.";
    const waiting = render(() => (
      <GroupApprovalCard approval={browserFill} botName="Scout" waitingName="Ada" canAnswer />
    ));
    expect(waiting.getByText(warning).closest("li")?.className).toContain(
      "approval__caution--danger",
    );
    expect(waiting.queryByText("Always allow")).toBeNull();
    waiting.unmount();

    const settled = render(() => (
      <GroupApprovalCard
        approval={{ ...browserFill, decided: true }}
        botName="Scout"
        waitingName="Ada"
        canAnswer={false}
      />
    ));
    expect(settled.getByText("Action approved")).toBeTruthy();
    expect(settled.queryByText(warning)).toBeNull();
    flush(() => fireEvent.click(settled.getByRole("button", { name: "Details" })));
    expect(settled.getByText(warning).closest("li")?.className).toContain(
      "approval__caution--danger",
    );
    settled.unmount();

    const escaped = render(() => (
      <GroupApprovalCard
        approval={{
          ...browserFill,
          approval: "a-http-fill-escaped",
          http_fill_origin: "http://clinic\u202e.example",
        }}
        botName="Scout"
        waitingName="Ada"
        canAnswer
      />
    ));
    expect(escaped.container.textContent).toContain("http://clinic\\u{202e}.example");
    expect(escaped.container.textContent).not.toContain("\u202e");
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
        approval={{ ...draftReview, direct: false, can_answer: false }}
        botName="Scout"
        waitingName="Ada"
        canAnswer={false}
      />
    ));
    expect(view.container.querySelector("h2")?.textContent).toBe("Email draft");
    expect(
      view.container
        .querySelector("[data-approval]")
        ?.classList.contains("approval--group-readonly"),
    ).toBe(true);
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
    expect(
      view.container
        .querySelector("[data-approval]")
        ?.classList.contains("approval--group-readonly"),
    ).toBe(false);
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

  it("shows the outgoing draft's L1/L2/L3 notices with the matching actions", () => {
    const labels = (container: HTMLElement) =>
      [...container.querySelectorAll("button")].map(
        (button) => button.textContent?.trim() || button.getAttribute("aria-label"),
      );

    const direct = render(() => (
      <GroupApprovalCard
        approval={{ ...draftReview, direct: true }}
        botName="Scout"
        waitingName="Ada"
        viewer="u1"
        canAnswer
      />
    ));
    expect(direct.container.textContent).not.toContain("Waiting for Ada");
    expect(labels(direct.container)).toEqual(["Send", "Discard", "Copy"]);
    cleanup();

    const cover = render(() => (
      <GroupApprovalCard
        approval={{ ...draftReview, direct: false }}
        botName="Scout"
        waitingName="Ada"
        viewer="u1"
        canAnswer
      />
    ));
    expect(cover.container.textContent).toContain(
      "Waiting for Ada to approve — you can also respond",
    );
    expect(labels(cover.container)).toEqual(["Send", "Discard", "Copy"]);
    cleanup();

    const owner = render(() => (
      <GroupApprovalCard
        approval={{ ...draftReview, direct: false, can_answer: false, owner_only: true }}
        botName="Scout"
        waitingName="Ada"
        viewer="u1"
      />
    ));
    expect(owner.container.textContent).toContain(
      "Waiting for Ada to approve (computer owner only)",
    );
    expect(labels(owner.container)).toEqual(["Copy"]);
    cleanup();

    const waiting = render(() => (
      <GroupApprovalCard
        approval={{ ...draftReview, direct: false, can_answer: false }}
        botName="Scout"
        waitingName="Ada"
        viewer="u1"
      />
    ));
    expect(waiting.container.textContent).toContain("Waiting for Ada to approve");
    expect(waiting.container.textContent).not.toContain("you can also respond");
    expect(labels(waiting.container)).toEqual(["Copy"]);
  });

  it("renders a read-only waiting approval flat and keeps an answerable one raised", () => {
    const readOnly = render(() => (
      <GroupApprovalCard approval={routine} botName="Scout" waitingName="Ada" canAnswer={false} />
    ));
    expect(
      readOnly.container
        .querySelector("[data-approval]")
        ?.classList.contains("approval--group-readonly"),
    ).toBe(true);
    expect(readOnly.container.querySelector('[class~="approval__actions"]')).toBeNull();
    readOnly.unmount();

    const answerable = render(() => (
      <GroupApprovalCard approval={routine} botName="Scout" waitingName="Ada" canAnswer />
    ));
    expect(
      answerable.container
        .querySelector("[data-approval]")
        ?.classList.contains("approval--group-readonly"),
    ).toBe(false);
    expect(answerable.container.querySelector('[class~="approval__actions"]')).toBeTruthy();
  });
});

describe("GroupApprovalCard Thread attribution", () => {
  it("renders the source row on an active card and falls back without a title", () => {
    const onOpen = vi.fn();
    const active = render(() => (
      <GroupApprovalCard
        approval={routine}
        botName="Scout"
        waitingName="Ada"
        canAnswer
        threadSource={{ title: "Launch notes", onOpen }}
      />
    ));
    const link = active.getByRole("button", { name: "Open source Thread: Launch notes" });
    expect(link.textContent).toBe("From Thread: Launch notes");
    expect(link.getAttribute("title")).toBeNull();
    expect(link.closest("header")?.querySelector("h2")?.textContent).toContain("Scout");
    flush(() => fireEvent.click(link));
    expect(onOpen).toHaveBeenCalledTimes(1);
    active.unmount();

    const fallback = render(() => (
      <GroupApprovalCard
        approval={routine}
        botName="Scout"
        waitingName="Ada"
        canAnswer
        threadSource={{ title: null, onOpen }}
      />
    ));
    expect(
      fallback.getByRole("button", { name: "Open source Thread: From its Thread" }).textContent,
    ).toBe("From its Thread");
  });

  it("renders no source row when threadSource is absent", () => {
    const view = render(() => (
      <GroupApprovalCard approval={routine} botName="Scout" waitingName="Ada" canAnswer />
    ));
    expect(view.queryByRole("button", { name: /^Open source Thread:/ })).toBeNull();
  });

  it("keeps the settled row minimal and shows the source row at the top of expanded details", () => {
    const onOpen = vi.fn();
    const settledApproval: ApprovalAudienceView = {
      ...routine,
      approval: "a-settled",
      summary: "",
      cwd: undefined,
      arguments: undefined,
      cautions: [],
      decided: true,
    };
    const view = render(() => (
      <GroupApprovalCard
        approval={settledApproval}
        botName="Scout"
        waitingName="Ada"
        canAnswer={false}
        threadSource={{ title: "Launch notes", onOpen }}
      />
    ));
    const article = element<HTMLElement>(view.container, "[data-approval]");
    expect(article.classList.contains("approval--settled")).toBe(true);
    expect(view.queryByRole("button", { name: /^Open source Thread:/ })).toBeNull();
    const toggle = view.getByRole("button", { name: "Details" });
    const detailsId = toggle.getAttribute("aria-controls");
    expect(detailsId).toBeTruthy();
    flush(() => fireEvent.click(toggle));
    const link = view.getByRole("button", { name: "Open source Thread: Launch notes" });
    expect(link.parentElement?.id).toBe(detailsId);
    expect(link.parentElement?.firstElementChild).toBe(link);
    expect(link.textContent).toBe("From Thread: Launch notes");
    flush(() => fireEvent.click(link));
    expect(onOpen).toHaveBeenCalledTimes(1);
  });

  it("renders the source row in an outgoing draft header", () => {
    const onOpen = vi.fn();
    const draftApproval: ApprovalAudienceView = {
      ...routine,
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
    const view = render(() => (
      <GroupApprovalCard
        approval={draftApproval}
        botName="Scout"
        waitingName="Ada"
        canAnswer
        threadSource={{ title: "Launch notes", onOpen }}
      />
    ));
    const link = view.getByRole("button", { name: "Open source Thread: Launch notes" });
    expect(link.textContent).toBe("From Thread: Launch notes");
    expect(link.closest("header")?.querySelector("h2")?.textContent).toBe("Email draft");
    flush(() => fireEvent.click(link));
    expect(onOpen).toHaveBeenCalledTimes(1);
  });
});
