import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Computer, MemoryList, Rule } from "@/shared/api";
import { setLocale, t, useCatalogs } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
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
  await useCatalogs("app");
});
beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  forgetShortcutLayers();
});

describe("RulesTab rule list", () => {
  it("renders current Bot rules read-only with a manage link to Permissions", () => {
    const view = renderTab([rule()], { parts: "rules" });
    expect(view.getByRole("heading", { name: "Approval rules" })).toBeTruthy();
    expect(view.container.textContent).toContain("Ask first · Create automation");
    // Settings → Permissions owns rule creation.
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
    expect(quiet.container.querySelector("[data-memory-near-full]")).toBeNull();
    expect(quiet.container.textContent).not.toContain("3199");
    cleanup();

    const nearlyFull = renderTab([], { memories: memory(3200) });
    expect(nearlyFull.container.querySelector("[data-memory-near-full]")?.textContent).toBe(
      t("bot.memory.nearFull"),
    );
    expect(nearlyFull.container.textContent).not.toContain("3200");
  });
});

describe("RulesTab Computers", () => {
  it("names the Computer a prefix rule covers, including the Bot's Home", () => {
    const view = renderTab(
      [rule({ rule: "r1", tool: "shell", computer: "p2" }), rule({ rule: "r2", tool: "shell" })],
      { bot: grantedBot, computers: [home, laptop], parts: "rules" },
    );
    expect(view.getAllByText("Ask first · Run commands")).toHaveLength(2);
    expect(view.getByText("My MacBook")).toBeTruthy();
    expect(view.getByText("Studio Laptop")).toBeTruthy();
  });

  it("says why a saved rule cannot act until the grant returns", () => {
    const revoked = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot,
      computers: [home, laptop],
      parts: "rules",
    });
    expect(revoked.container.textContent).toContain(
      "Access to this computer was revoked, so this rule doesn’t apply right now",
    );
    cleanup();

    const restored = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot: grantedBot,
      computers: [home, laptop],
      parts: "rules",
    });
    expect(restored.container.textContent).not.toContain("not in effect");
    expect(restored.container.textContent).toContain("Ask first · Run commands");
    expect(restored.container.textContent).toContain("My MacBook");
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
    expect(view.getByText("Ask first · s1 · search")).toBeTruthy();
    expect(view.container.textContent).not.toContain("Removed Computer");
    expect(view.container.textContent).not.toContain("not in effect");
  });

  it("uses the app Computer a consent rule names for its name and warning", () => {
    const view = renderTab(
      [rule({ rule: "r1", tool: "app_click", computer: null, app_computer: "p2" })],
      { bot, computers: [home, laptop], parts: "rules" },
    );
    expect(view.container.textContent).toContain("Ask first · App control");
    expect(view.container.textContent).toContain("My MacBook · Local computer");
    expect(view.container.textContent).toContain(
      "Access to this computer was revoked, so this rule doesn’t apply right now",
    );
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
    expect(loading.container.textContent).toContain("Ask first · Run commands");
    expect(loading.container.textContent).not.toContain("Removed Computer");
  });

  it("marks a Computer that lost its pairing, but not an older answer without the field", () => {
    const unpaired = { ...laptop, paired: false } as Computer;
    const lost = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot: grantedBot,
      computers: [home, unpaired],
      parts: "rules",
    });
    expect(lost.container.textContent).toContain(
      "This computer is no longer paired, so this rule doesn’t apply right now",
    );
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
    expect(view.container.textContent).toContain("Studio Laptop · p3");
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
  it("folds a screen rule with no Computer with the Bot's Home-bound screen rule", () => {
    const view = renderTab(
      [
        rule({ rule: "r1", tool: "left_click", screen: true, computer: null }),
        rule({ rule: "r2", tool: "screenshot", screen: true, computer: "p1" }),
      ],
      { bot, computers: [home], parts: "rules" },
    );
    expect(view.getByText("Ask first · Screen control")).toBeTruthy();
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
        rule({ rule: "r1", effect: "allow", tool: "left_click", screen: true, computer: "p1" }),
        rule({ rule: "r2", effect: "allow", tool: "double_click", screen: true, computer: "p1" }),
      ],
      { onRulesRemove, parts: "rules" },
    );
    expect(view.getByText("Allow · Screen control")).toBeTruthy();
    const remove = view.getByRole("button", {
      name: "Remove permission for Scout: Allow · Screen control · Studio Laptop · Local computer",
    });

    flush(() => fireEvent.click(remove));
    expect(onRulesRemove).not.toHaveBeenCalled();
    expect(
      view.getByText("After removing, Scout will ask you again next time it tries this."),
    ).toBeTruthy();
    const confirm = view.getByRole("button", { name: "Remove" }) as HTMLButtonElement;
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(onRulesRemove).toHaveBeenCalledWith(["r1", "r2"]));
    expect(confirm.disabled).toBe(true);
    finish();
    await waitFor(() => expect(view.queryByRole("button", { name: "Remove" })).toBeNull());
    expect(
      (
        view.getByRole("button", {
          name: "Remove permission for Scout: Allow · Screen control · Studio Laptop · Local computer",
        }) as HTMLButtonElement
      ).disabled,
    ).toBe(false);
  });

  it("shows the ask-rule consequence hint when arming removal of an ask rule", () => {
    const view = renderTab([rule({ rule: "r1", effect: "ask", tool: "automation_create" })], {
      parts: "rules",
    });
    flush(() =>
      fireEvent.click(
        view.getByRole("button", {
          name: "Remove permission for Scout: Ask first · Create automation",
        }),
      ),
    );
    expect(
      view.getByText("After removing, Scout may do this without asking you first."),
    ).toBeTruthy();
  });

  it("keeps keyboard focus on the failed row when rule removal is refused or rejects", async () => {
    const rules = [
      rule({ rule: "r1", effect: "ask", tool: "automation_create" }),
      rule({ rule: "r2", effect: "allow", tool: "shell", command_prefix: "git", computer: "p1" }),
    ];
    const onRulesRemove = vi
      .fn<(ids: string[]) => Promise<boolean>>()
      .mockResolvedValueOnce(false)
      .mockRejectedValueOnce(new Error("remove failed"));
    const view = renderTab(rules, { onRulesRemove, parts: "rules" });

    const firstLabel = "Remove permission for Scout: Ask first · Create automation";
    flush(() => fireEvent.click(view.getByRole("button", { name: firstLabel })));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(onRulesRemove).toHaveBeenNthCalledWith(1, ["r1"]));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: firstLabel })),
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: firstLabel })));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(onRulesRemove).toHaveBeenNthCalledWith(2, ["r1"]));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: firstLabel })),
    );
  });

  it("shows a family's warning when any underlying rule is not in effect", () => {
    const view = renderTab(
      [
        rule({ rule: "r1", tool: "app_click", app_computer: "p2" }),
        rule({ rule: "r2", tool: "app_type", app_computer: "p2" }),
      ],
      { bot, computers: [home, laptop], parts: "rules" },
    );
    expect(view.getByText("Ask first · App control")).toBeTruthy();
    expect(view.container.textContent).toContain("My MacBook · Local computer");
    expect(view.container.textContent).toContain(
      "Access to this computer was revoked, so this rule doesn’t apply right now",
    );
  });

  it("returns focus to the remove control when its confirmation is canceled", async () => {
    const view = renderTab([rule()], { parts: "rules" });
    const remove = view.getByRole("button", {
      name: "Remove permission for Scout: Ask first · Create automation",
    });
    flush(() => fireEvent.click(remove));
    const cancel = view.getByRole("button", { name: "Cancel" });
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    flush(() => closeShortcutLayer());
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", {
          name: "Remove permission for Scout: Ask first · Create automation",
        }),
      ),
    );
    expect(view.onRulesRemove).not.toHaveBeenCalled();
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
    expect(revoked.container.textContent).toContain(
      "Access to this computer was revoked, so this rule doesn’t apply right now",
    );
    cleanup();

    const unpaired = { ...laptop, paired: false } as Computer;
    const lost = renderTab([rule({ rule: "r1", tool: "left_mouse_up", computer: "p2" })], {
      bot: grantedBot,
      computers: [home, unpaired],
      parts: "rules",
    });
    expect(lost.container.textContent).toContain(
      "This computer is no longer paired, so this rule doesn’t apply right now",
    );
  });

  it("warns when a screen rule family's Computer is gone, revoked, or unpaired", () => {
    const family = (computer: string) => [
      rule({ rule: "r1", tool: "left_click", screen: true, computer }),
      rule({ rule: "r2", tool: "double_click", screen: true, computer }),
    ];

    const gone = renderTab(family("p9"), { bot, computers: [home], parts: "rules" });
    expect(gone.container.textContent).toContain("Ask first · Screen control");
    expect(gone.container.textContent).toContain("Removed Computer");
    expect(gone.container.textContent).toContain("Target Computer removed · not in effect");
    cleanup();

    const revoked = renderTab(family("p2"), { bot, computers: [home, laptop], parts: "rules" });
    expect(revoked.container.textContent).toContain(
      "Access to this computer was revoked, so this rule doesn’t apply right now",
    );
    cleanup();

    const unpaired = { ...laptop, paired: false } as Computer;
    const lost = renderTab(family("p2"), {
      bot: grantedBot,
      computers: [home, unpaired],
      parts: "rules",
    });
    expect(lost.container.textContent).toContain(
      "This computer is no longer paired, so this rule doesn’t apply right now",
    );
  });
});
