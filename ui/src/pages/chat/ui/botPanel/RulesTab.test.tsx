import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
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
  memories?: MemoryList;
  parts?: "all" | "rules" | "memory";
  isOwner?: boolean;
  onRulesRemove?: (rules: string[]) => unknown;
  onOpenApprovals?: () => void;
}

function renderTab(rules: Rule[], options: TabOptions = {}) {
  const currentBot = options.bot ?? bot;
  const computers = options.computers ?? [home];
  const onRulesRemove = vi.fn(options.onRulesRemove ?? (async () => {}));
  const onOpenApprovals = vi.fn(options.onOpenApprovals ?? (() => {}));
  const view = render(() => (
    <RulesTab
      bot={() => currentBot}
      computers={() => computers}
      boards={() => []}
      isOwner={() => options.isOwner ?? true}
      rules={() => rules}
      memories={() => options.memories ?? memories}
      busy={() => false}
      onRulesRemove={onRulesRemove}
      onMemorySave={vi.fn(async () => true)}
      onMemoryRemove={vi.fn(async () => {})}
      parts={options.parts}
      onOpenApprovals={onOpenApprovals}
    />
  ));
  return Object.assign(view, { onRulesRemove, onOpenApprovals });
}

beforeAll(async () => {
  setLocale("en-US");
  await useCatalogs("botGrants");
});
beforeEach(() => setLocale("en-US"));
afterEach(cleanup);

describe("RulesTab rule list", () => {
  it("renders current Bot rules read-only with a manage link to Approvals", () => {
    const view = renderTab([rule()], { parts: "rules" });
    expect(view.getByRole("heading", { name: "Approval rules" })).toBeTruthy();
    expect(view.container.textContent).toContain("Create automation");
    expect(view.container.querySelector(".chip--ask")).toBeNull();
    expect(view.container.querySelector(".chip--allow")).toBeNull();
    expect(view.container.querySelector(".badge")?.textContent).toBe("Ask");
    // The rules page no longer edits rules; Settings → Approvals owns that.
    expect(view.container.querySelector("form")).toBeNull();
    expect(view.container.querySelector('select[name="rule_tool"]')).toBeNull();
    expect(view.container.querySelector('input[name="rule_command"]')).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Manage in Approvals" })));
    expect(view.onOpenApprovals).toHaveBeenCalledOnce();
  });

  it("shows the empty state and no add form when no rule is saved", () => {
    const view = renderTab([], { parts: "rules" });
    expect(view.getByText("No rule is set.")).toBeTruthy();
    expect(view.container.querySelector("form")).toBeNull();
    expect(view.getByRole("button", { name: "Manage in Approvals" })).toBeTruthy();
  });

  it("names a rule's built-in tool in the reader's language", () => {
    const view = renderTab([rule()], { parts: "rules" });
    expect(view.container.textContent).toContain("Create automation");
    expect(view.container.textContent).not.toContain("automation_create");
  });

  it("keeps an external MCP tool's own name", () => {
    const view = renderTab([rule({ tool: "mcp_write", server: "s1", server_name: "Files" })], {
      parts: "rules",
    });
    expect(view.container.textContent).toContain("mcp_write");
    expect(view.container.textContent).not.toContain("Create automation");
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
    const view = renderTab([], { memories: boardMemory, parts: "memory" });
    expect(view.container.textContent).toContain("Notes · Board (bd123456)");
    expect(view.container.textContent).toContain("Board");
  });

  it("keeps byte counts off the panel and hints only when a scope nears its limit", () => {
    const memory = (size: number) =>
      ({
        entries: [
          {
            memory: "m1",
            kind: "rule",
            scope: "owner",
            scope_id: null,
            author: "u1",
            author_bot: false,
            source: "s1",
            source_kind: "run",
            size,
            readable: true,
            removable: false,
            text: "A saved preference.",
          },
        ],
        used: { rule: size },
        limits: { rule: 4000, note: 16000 },
      }) as unknown as MemoryList;

    const quiet = renderTab([], { memories: memory(3199) });
    expect(quiet.container.querySelector(".memory__capacity")).toBeNull();
    expect(quiet.container.querySelector("[data-memory-near-full]")).toBeNull();
    expect(quiet.container.textContent).not.toContain("3199");
    cleanup();

    const nearlyFull = renderTab([], { memories: memory(3200) });
    expect(nearlyFull.container.querySelector(".memory__capacity")).toBeNull();
    expect(nearlyFull.container.querySelector("[data-memory-near-full]")?.textContent).toBe(
      t("bot.memory.nearFull"),
    );
    expect(nearlyFull.container.textContent).not.toContain("3200");
  });
});

describe("RulesTab Computers", () => {
  it("names the Computer a rule covers and leaves a Home rule plain", () => {
    const view = renderTab(
      [rule({ rule: "r1", tool: "shell", computer: "p2" }), rule({ rule: "r2", tool: "shell" })],
      { bot: grantedBot, computers: [home, laptop], parts: "rules" },
    );
    const names = [...view.container.querySelectorAll(".row__name")].map(
      (node) => node.textContent,
    );
    expect(names).toEqual(["Shell command · My MacBook", "Shell command"]);
  });

  it("says why a saved rule cannot act until the grant returns", () => {
    const revoked = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot,
      computers: [home, laptop],
      parts: "rules",
    });
    expect(revoked.container.textContent).toContain("Computer access revoked · not in effect");
    cleanup();

    const restored = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot: grantedBot,
      computers: [home, laptop],
      parts: "rules",
    });
    expect(restored.container.textContent).not.toContain("not in effect");
    expect(restored.container.textContent).toContain("Shell command · My MacBook");
  });

  it("keeps an MCP rule effective when its row names a Computer without a grant", () => {
    const view = renderTab([rule({ rule: "r1", tool: "search", server: "s1", computer: "p2" })], {
      bot,
      computers: [home, laptop],
      parts: "rules",
    });
    // The Space answers a server's tool itself; only a Computer action depends
    // on the Computer Grant.
    expect(view.container.textContent).not.toContain("not in effect");
  });

  it("never reads an auto-saved MCP rule's server id as a Computer", () => {
    // An automatic Allow for a server's tool records the server id in the
    // rule's `computer` field; it names no Computer and carries no machine
    // failure.
    const view = renderTab([rule({ rule: "r1", tool: "search", server: "s1", computer: "s1" })], {
      bot: grantedBot,
      computers: [home, laptop],
      parts: "rules",
    });
    expect(view.container.querySelector(".row__name")?.textContent).toBe("s1 · search");
    expect(view.container.textContent).not.toContain("Removed Computer");
    expect(view.container.textContent).not.toContain("not in effect");
  });

  it("uses the app Computer a consent rule names for its name and warning", () => {
    const view = renderTab(
      [rule({ rule: "r1", tool: "app_click", computer: null, app_computer: "p2" })],
      { bot, computers: [home, laptop], parts: "rules" },
    );
    expect(view.container.querySelector(".row__name")?.textContent).toContain("My MacBook");
    expect(view.container.textContent).toContain("Computer access revoked · not in effect");
  });

  it("marks a rule whose Computer left and ignores an unanswered list", () => {
    const gone = renderTab([rule({ rule: "r1", tool: "shell", computer: "p9" })], {
      bot,
      computers: [home],
      parts: "rules",
    });
    expect(gone.container.textContent).toContain("Target Computer removed · not in effect");
    cleanup();

    // An empty list is a read still on its way, not evidence of revocation.
    const loading = renderTab([rule({ rule: "r1", tool: "shell", computer: "p9" })], {
      bot,
      computers: [],
      parts: "rules",
    });
    expect(loading.container.textContent).not.toContain("not in effect");
    expect(loading.container.querySelector(".row__name")?.textContent).toBe("Shell command");
    expect(loading.container.textContent).not.toContain("Removed Computer");
  });

  it("marks a Computer that lost its pairing, but not an older answer without the field", () => {
    const unpaired = { ...laptop, paired: false } as Computer;
    const lost = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot: grantedBot,
      computers: [home, unpaired],
      parts: "rules",
    });
    expect(lost.container.textContent).toContain("Target Computer not paired · not in effect");
    cleanup();

    // A Space that predates the field says nothing either way; it is not a
    // revocation.
    const older = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot: grantedBot,
      computers: [home, laptop],
      parts: "rules",
    });
    expect(older.container.textContent).not.toContain("not in effect");
  });

  it("names two Computers with one name apart", () => {
    const twin = { ...home, id: "p3", name: "Studio Laptop" } as Computer;
    const view = renderTab([rule({ rule: "r1", tool: "shell", computer: "p3" })], {
      bot: { ...bot, granted_computers: ["p3"] } as Bot,
      computers: [home, twin],
      parts: "rules",
    });
    const name = view.container.querySelector(".row__name")?.textContent ?? "";
    expect(name).toContain("Studio Laptop · ");
    expect(name).toContain("p3");
  });

  it("marks an old unbound rule on an SSH Home as not in effect", () => {
    const view = renderTab([rule({ rule: "r1", tool: "shell" })], {
      bot: { ...bot, computer: "s1" } as Bot,
      computers: [sshHome],
      parts: "rules",
    });
    expect(view.container.textContent).toContain("No SSH Computer named · not in effect");
  });
});

describe("RulesTab rule families", () => {
  it("folds an unbound screen rule with the Bot's Home-bound screen rule", () => {
    const view = renderTab(
      [
        rule({ rule: "r1", tool: "left_click", computer: null }),
        rule({ rule: "r2", tool: "screenshot", screen: true, computer: "p1" }),
      ],
      { bot, computers: [home], parts: "rules" },
    );
    expect(
      [...view.container.querySelectorAll(".row__name")].map((node) => node.textContent),
    ).toEqual(["Screen control"]);
  });

  it("folds a screen consent family and removes it in one batch", async () => {
    let finish!: () => void;
    const onRulesRemove = vi.fn(
      () =>
        new Promise<void>((resolve) => {
          finish = resolve;
        }),
    );
    const view = renderTab(
      [
        rule({ rule: "r1", tool: "left_click", computer: "p1" }),
        rule({ rule: "r2", tool: "double_click", computer: "p1" }),
      ],
      { onRulesRemove, parts: "rules" },
    );
    expect(
      [...view.container.querySelectorAll(".row__name")].map((node) => node.textContent),
    ).toEqual(["Screen control"]);
    const remove = view.getByRole("button", {
      name: "Remove the rules for Screen control",
    }) as HTMLButtonElement;

    flush(() => fireEvent.click(remove));
    await waitFor(() => expect(onRulesRemove).toHaveBeenCalledWith(["r1", "r2"]));
    expect(remove.disabled).toBe(true);
    finish();
    await waitFor(() => expect(remove.disabled).toBe(false));
  });

  it("shows a family's warning when any underlying rule is not in effect", () => {
    const view = renderTab(
      [
        rule({ rule: "r1", tool: "app_click", app_computer: "p2" }),
        rule({ rule: "r2", tool: "app_type", app_computer: "p2" }),
      ],
      { bot, computers: [home, laptop], parts: "rules" },
    );
    expect(view.container.querySelector(".row__name")?.textContent).toBe(
      "App control · My MacBook",
    );
    expect(view.container.querySelectorAll(".row__warning")).toHaveLength(1);
    expect(view.container.textContent).toContain("Computer access revoked · not in effect");
  });
});

describe("RulesTab historical screen rules", () => {
  it("warns when a single historical screen rule's Computer is gone, revoked, or unpaired", () => {
    const gone = renderTab([rule({ rule: "r1", tool: "left_click", computer: "p9" })], {
      bot,
      computers: [home],
      parts: "rules",
    });
    expect(gone.container.textContent).toContain("Target Computer removed · not in effect");
    cleanup();

    const revoked = renderTab([rule({ rule: "r1", tool: "left_click", computer: "p2" })], {
      bot,
      computers: [home, laptop],
      parts: "rules",
    });
    expect(revoked.container.textContent).toContain("Computer access revoked · not in effect");
    cleanup();

    const unpaired = { ...laptop, paired: false } as Computer;
    const lost = renderTab([rule({ rule: "r1", tool: "left_mouse_up", computer: "p2" })], {
      bot: grantedBot,
      computers: [home, unpaired],
      parts: "rules",
    });
    expect(lost.container.textContent).toContain("Target Computer not paired · not in effect");
  });

  it("warns when a historical screen rule family's Computer is gone, revoked, or unpaired", () => {
    const family = (computer: string) => [
      rule({ rule: "r1", tool: "left_click", computer }),
      rule({ rule: "r2", tool: "double_click", computer }),
    ];

    const gone = renderTab(family("p9"), { bot, computers: [home], parts: "rules" });
    expect(gone.container.querySelector(".row__name")?.textContent).toBe(
      "Screen control · Removed Computer",
    );
    expect(gone.container.textContent).toContain("Target Computer removed · not in effect");
    cleanup();

    const revoked = renderTab(family("p2"), { bot, computers: [home, laptop], parts: "rules" });
    expect(revoked.container.textContent).toContain("Computer access revoked · not in effect");
    cleanup();

    const unpaired = { ...laptop, paired: false } as Computer;
    const lost = renderTab(family("p2"), {
      bot: grantedBot,
      computers: [home, unpaired],
      parts: "rules",
    });
    expect(lost.container.textContent).toContain("Target Computer not paired · not in effect");
  });
});
