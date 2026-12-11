import { cleanup, render } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, MemoryList, Rule } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import RulesTab from "./RulesTab";

const bot = { id: "b1", name: "Scout", owner: "u1" } as Bot;
const memories = { entries: [], used: {}, limits: {} } as MemoryList;

function rule(overrides: Partial<Rule> = {}): Rule {
  return {
    rule: "r1",
    bot: "b1",
    user: "u1",
    effect: "ask",
    tool: "automation_create",
    command_prefix: null,
    path_prefix: null,
    screen: false,
    seq: "1",
    ...overrides,
  };
}

function renderTab(rules: Rule[]) {
  return render(() => (
    <RulesTab
      bot={() => bot}
      isOwner={() => true}
      rules={() => rules}
      memories={() => memories}
      hosted={() => false}
      busy={() => false}
      effect={() => "ask"}
      tool={() => ""}
      command={() => ""}
      path={() => ""}
      patch={() => {}}
      addRule={() => {}}
      onRuleRemove={vi.fn(async () => {})}
      onMemorySave={vi.fn(async () => true)}
      onMemoryRemove={vi.fn(async () => {})}
    />
  ));
}

beforeEach(() => setLocale("en-US"));
afterEach(cleanup);

describe("RulesTab tool names", () => {
  it("names a rule's built-in tool in the reader's language", () => {
    const view = renderTab([rule()]);
    expect(view.container.textContent).toContain("Create automation");
    expect(view.container.textContent).not.toContain("automation_create");
  });

  it("keeps an external MCP tool's own name", () => {
    const view = renderTab([rule({ tool: "mcp_write", server: "s1", server_name: "Files" })]);
    expect(view.container.textContent).toContain("mcp_write");
    expect(view.container.textContent).not.toContain("Create automation");
  });

  it("offers the add form's built-in tools with their reader's names", () => {
    const view = renderTab([]);
    const options = [...view.container.querySelectorAll("option")].map(
      (option) => option.textContent,
    );
    expect(options).toContain("Shell command");
    expect(options).toContain("Read file");
    expect(options).not.toContain("shell");
  });
});
