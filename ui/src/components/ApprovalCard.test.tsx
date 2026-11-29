import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import type { Approval } from "../types";
import ApprovalCard from "./ApprovalCard";

// The first action of a Bot on the User's own Computer.
const firstUse: Approval = {
  approval: "a1",
  run: "r1",
  bot: "b1",
  chat: "h1",
  action: "act1",
  step: 1,
  tool: "shell",
  summary: "shell: printf hi > a.txt",
  reason: "first_use_local",
  rule: null,
};

// An action a rule of the User's stops every time, as the Space describes it.
// The Space said no lasting rule can come from this one, so the card promises
// no Always allow and no scope.
const byRule: Approval = {
  ...firstUse,
  approval: "a2",
  action: "act2",
  tool: "write_file",
  summary: "write_file: notes.txt",
  reason: "rule",
  rule: "rule1",
  lasting_scope: null,
};

function card(approval: Approval, pending = false) {
  return render(() => (
    <ApprovalCard
      approval={approval}
      botName="Scout"
      pending={pending}
      onDecide={() => undefined}
    />
  ));
}

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

function buttons(container: HTMLElement, selector = ".approval__actions button") {
  return [...container.querySelectorAll<HTMLButtonElement>(selector)];
}

function texts(container: HTMLElement, selector: string) {
  return [...container.querySelectorAll(selector)].map((node) => node.textContent);
}

afterEach(cleanup);

describe("ApprovalCard", () => {
  it("asks a question about the Bot, not a tool identifier", () => {
    const first = card(firstUse);
    expect(element(first.container, ".approval__head").textContent).toContain(
      "Allow Scout to run a command on your computer?",
    );
    // The Bot's picture stands beside the question.
    expect(first.container.querySelector(".approval .bav")).not.toBeNull();

    const rule = card(byRule);
    expect(element(rule.container, ".approval__head").textContent).toContain(
      "Allow Scout to access your files?",
    );

    const plain = card({ ...firstUse, reason: "rule", tool: "run_skill_script" });
    expect(element(plain.container, ".approval__head").textContent).toContain(
      "Allow Scout to run a command?",
    );

    // The one action of the User's Computer that is not a command or a file
    // says whose computer it is, in the same words as the reason below it.
    const local = card({ ...firstUse, reason: "first_use_local", tool: "screenshot" });
    expect(element(local.container, ".approval__head").textContent).toContain(
      "Allow Scout to use your computer?",
    );
    expect(element(local.container, ".approval__reason").textContent).toBe(
      "This is the first time Scout uses your Computer.",
    );

    const other = card({ ...firstUse, reason: "rule", tool: "screenshot" });
    expect(element(other.container, ".approval__head").textContent).toContain(
      "Allow Scout to do this?",
    );
  });

  it("shows the action's tool, the Space's summary, and where it runs", () => {
    const screen = card({ ...firstUse, cwd: "reports/2026" });

    expect(element(screen.container, ".approval__tool").textContent).toBe("shell");
    expect(element(screen.container, ".approval__summary").textContent).toBe(
      "shell: printf hi > a.txt",
    );
    expect(element(screen.container, ".approval__cwd").textContent).toBe("Runs in reports/2026");

    // An action with no recorded directory says nothing about one.
    const bare = card(firstUse);
    expect(bare.container.querySelector(".approval__cwd")).toBeNull();
  });

  it("folds a long summary until the reader opens it", () => {
    const summary = `shell: ${"printf 42 && ".repeat(40)}printf done`;
    const screen = card({ ...firstUse, summary });

    expect(element(screen.container, ".approval__summary").className).toContain(
      "approval__summary--folded",
    );
    const expand = element<HTMLButtonElement>(screen.container, ".approval__expand");
    expect(expand.textContent).toBe("Show the full action");
    expect(expand.getAttribute("aria-expanded")).toBe("false");

    flush(() => fireEvent.click(expand));

    expect(element(screen.container, ".approval__summary").className).not.toContain(
      "approval__summary--folded",
    );
    expect(element(screen.container, ".approval__expand").textContent).toBe("Show less");
  });

  it("treats a server's tool as the server's, whatever the tool is called", () => {
    // A server names its own tools, so a tool called `shell` is not the
    // built-in command tool: the Space names no caution for it and the card
    // says it comes from a server.
    const screen = card({
      ...firstUse,
      tool: "shell",
      server: "s1",
      summary: "docs: shell: run a search",
      reason: "first_mcp_call",
      lasting_scope: { server: { server: "docs" } },
    });

    expect(element(screen.container, ".approval__head h3").textContent).toBe(
      "Allow Scout to use shell from an MCP server?",
    );
    expect(element(screen.container, ".approval__source").textContent).toBe("From an MCP server");
    expect(element(screen.container, ".approval__summary").textContent).toBe(
      "docs: shell: run a search",
    );
    expect(screen.container.querySelector(".approval__caution")).toBeNull();
  });

  it("shows one chip for each caution and none when the record names none", () => {
    const none = card(firstUse);
    expect(none.container.querySelector(".approval__cautions")).toBeNull();

    const some = card({
      ...firstUse,
      cautions: ["not_undoable", "shares_data"],
    });
    expect(texts(some.container, ".approval__caution")).toEqual([
      "This can't be undone",
      "This shares your data outside this chat",
    ]);

    // A caution this client does not know is dropped, not printed.
    const future = card({
      ...firstUse,
      cautions: ["not_undoable", "changes_everything"],
    } as unknown as Approval);
    expect(texts(future.container, ".approval__caution")).toEqual(["This can't be undone"]);
  });

  it("shows what Always allow covers, and offers it only then", () => {
    const without = card(byRule);
    expect(without.container.querySelector(".approval__scope")).toBeNull();
    expect(buttons(without.container).map((button) => button.textContent)).toEqual([
      "Allow once",
      "Deny",
    ]);

    const with_ = card({
      ...byRule,
      lasting_scope: { shell: { prefix: "git" } },
    });
    expect(element(with_.container, ".approval__scope").textContent).toBe(
      'Always allow covers: shell commands starting with "git"',
    );
    expect(buttons(with_.container).map((button) => button.textContent)).toEqual([
      "Allow once",
      "Always allow",
      "Deny",
    ]);
  });

  it("words every recorded range, and keeps one it cannot read as written", () => {
    const root = card({ ...byRule, lasting_scope: { root: {} } });
    expect(element(root.container, ".approval__scope").textContent).toBe(
      "Always allow covers: files in the Workspace root",
    );

    const legacy = card({
      ...byRule,
      lasting_scope: { legacy: "reads go under /work" },
    });
    expect(element(legacy.container, ".approval__scope").textContent).toBe(
      "Always allow covers: reads go under /work",
    );

    // A Space from before the upgrade sends the sentence as a bare string.
    const sentence = card({
      ...byRule,
      lasting_scope: 'shell commands starting with "git"',
    });
    expect(element(sentence.container, ".approval__scope").textContent).toBe(
      'Always allow covers: shell commands starting with "git"',
    );
  });

  it("offers no lasting answer for a range that states nothing", () => {
    // A pre-upgrade record spelled "no lasting rule" as an empty string, and
    // an empty sentence would otherwise read as a nonempty label.
    const empty = card({ ...byRule, lasting_scope: "" });
    expect(empty.container.querySelector(".approval__scope")).toBeNull();
    expect(buttons(empty.container).map((button) => button.textContent)).toEqual([
      "Allow once",
      "Deny",
    ]);

    const emptyLegacy = card({ ...byRule, lasting_scope: { legacy: "" } });
    expect(emptyLegacy.container.querySelector(".approval__scope")).toBeNull();
    expect(buttons(emptyLegacy.container).map((button) => button.textContent)).toEqual([
      "Allow once",
      "Deny",
    ]);
  });

  it("shows the answer in place of the actions", () => {
    const allowed = card({ ...firstUse, decided: true });
    expect(element(allowed.container, ".approval__outcome").textContent).toBe("Action approved");
    expect(allowed.container.querySelector(".approval__actions")).toBeNull();

    const denied = card({ ...firstUse, decided: false });
    expect(element(denied.container, ".approval__outcome").textContent).toBe("Action denied");
    expect(denied.container.querySelector(".approval__actions")).toBeNull();
  });

  it("keeps the card while the answer is on its way", () => {
    const screen = card(firstUse, true);
    for (const button of buttons(screen.container)) {
      expect(button.disabled).toBe(true);
    }
  });

  it("shows control characters in the summary as escapes", () => {
    const screen = card({ ...firstUse, summary: "printf \u001b[31mred\u001b[0m\rnext" });
    expect(element(screen.container, ".approval__summary").textContent).toBe(
      "printf \\u{1b}[31mred\\u{1b}[0m\\u{d}next",
    );
  });
});
