import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Computer, MemoryList, Rule } from "@/shared/api";
import { setLocale, t, useCatalogs } from "@/shared/i18n";
import RulesTab from "./RulesTab";

const home = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  name: "Studio Laptop",
} as Computer;
const laptop = { ...home, id: "p2", online: false, name: "My MacBook" } as Computer;
// An SSH Computer runs Ask and Allow rules itself, so BotPanel passes
// hosted={false} for it like a Local Computer.
const sshHome = { ...home, id: "s1", name: "Build Box", kind: "ssh" } as Computer;

const bot = {
  id: "b1",
  name: "Scout",
  owner: "u1",
  computer: "p1",
  granted_computers: [],
  computer_access: {},
} as unknown as Bot;
const grantedBot = { ...bot, granted_computers: ["p2"] } as Bot;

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

interface TabOptions {
  bot?: Bot;
  computers?: Computer[];
  hosted?: boolean;
  tool?: string;
  memories?: MemoryList;
  addRule?: (computer?: string | null) => void | Promise<void>;
}

function renderTab(rules: Rule[], options: TabOptions = {}) {
  return render(() => (
    <RulesTab
      bot={() => options.bot ?? bot}
      computers={() => options.computers ?? [home]}
      boards={() => []}
      isOwner={() => true}
      rules={() => rules}
      memories={() => options.memories ?? memories}
      hosted={() => options.hosted ?? false}
      busy={() => false}
      effect={() => "ask"}
      tool={() => options.tool ?? ""}
      command={() => ""}
      path={() => ""}
      patch={() => {}}
      addRule={options.addRule ?? (() => {})}
      onRuleRemove={vi.fn(async () => {})}
      onMemorySave={vi.fn(async () => true)}
      onMemoryRemove={vi.fn(async () => {})}
    />
  ));
}

beforeAll(async () => {
  setLocale("en-US");
  await useCatalogs("botGrants");
});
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

describe("RulesTab memory scopes", () => {
  it("names a Board-scoped entry as a Board instead of a Group", () => {
    const boardMemory = {
      entries: [
        {
          memory: "m1",
          kind: "note",
          scope: "board",
          scope_id: "bd1234567890",
          author: "u1",
          author_bot: false,
          source: "r1",
          source_kind: "run",
          size: 12,
          readable: true,
          removable: false,
          text: "Short statuses work best here.",
        },
      ],
      used: { note: 12 },
      limits: { note: 1024 },
    } as unknown as MemoryList;
    const view = renderTab([], { memories: boardMemory });
    expect(view.container.textContent).toContain("Notes · Board (bd123456)");
    expect(view.container.textContent).toContain("Board");
  });
});

describe("RulesTab Computers", () => {
  it("names the Computer a rule covers and leaves a Home rule plain", () => {
    const view = renderTab(
      [rule({ rule: "r1", tool: "shell", computer: "p2" }), rule({ rule: "r2", tool: "shell" })],
      { bot: grantedBot, computers: [home, laptop] },
    );
    const names = [...view.container.querySelectorAll(".row__name")].map(
      (node) => node.textContent,
    );
    expect(names).toEqual(["My MacBook · Shell command", "Shell command"]);
  });

  it("offers the Home and granted Computers and sends the chosen one", () => {
    const addRule = vi.fn(async () => {});
    const view = renderTab([], {
      bot: grantedBot,
      computers: [home, laptop],
      tool: "shell",
      addRule,
    });
    const select = view.container.querySelector<HTMLSelectElement>('select[name="rule_computer"]');
    expect(select).not.toBeNull();
    expect([...(select?.options ?? [])].map((option) => option.textContent)).toEqual([
      "Studio Laptop (Home)",
      "My MacBook",
    ]);
    const form = view.container.querySelector("form.bot-form") as HTMLFormElement;
    // A rule left on the Home Computer sends no Computer, which keeps covering
    // the Home alone.
    fireEvent.submit(form);
    expect(addRule).toHaveBeenLastCalledWith(null);
    flush(() => fireEvent.change(select as HTMLSelectElement, { target: { value: "p2" } }));
    fireEvent.submit(form);
    expect(addRule).toHaveBeenLastCalledWith("p2");
  });

  it("hides the Computer choice on a single-Computer Bot", () => {
    const view = renderTab([], { bot, computers: [home] });
    expect(view.container.querySelector('select[name="rule_computer"]')).toBeNull();
  });

  it("keeps offering Computer rules to a Hosted Bot that holds a Local grant", () => {
    const view = renderTab([], {
      bot: grantedBot,
      computers: [home, laptop],
      hosted: true,
    });
    // The local tools run on the granted Computer, so its rules stay editable.
    expect(view.container.querySelector('select[name="rule_computer"]')).not.toBeNull();
    expect(view.container.textContent).toContain("My MacBook");
  });

  it("keeps the add form for an SSH Computer's rules", () => {
    const view = renderTab([], {
      bot: { ...bot, computer: "s1" } as Bot,
      computers: [sshHome],
      hosted: false,
    });
    expect(view.container.querySelector("form.bot-form")).not.toBeNull();
    expect(view.container.textContent).not.toContain(t("bot.rules.hosted"));
  });
});
