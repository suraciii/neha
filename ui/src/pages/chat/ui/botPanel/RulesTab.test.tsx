import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Computer, MemoryList, Rule } from "@/shared/api";
import { setLocale, t, useCatalogs } from "@/shared/i18n";
import type { Draft, RuleTargetState } from "../../model/botPanel";
import { ruleTargetState } from "../../model/botPanel";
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
// A Hosted Home runs Computer actions only on its granted Computers.
const hostedHome = { ...home, id: "h1", name: "Neha Cloud", kind: "hosted" } as Computer;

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
  ruleComputer?: string;
  ruleComputerStale?: boolean;
  tool?: string;
  memories?: MemoryList;
  onRulesRemove?: (rules: string[]) => unknown;
}

function renderTab(rules: Rule[], options: TabOptions = {}) {
  const currentBot = options.bot ?? bot;
  const computers = options.computers ?? [home];
  const [target, setTarget] = createSignal(options.ruleComputer ?? currentBot.computer);
  const [stale, setStale] = createSignal(options.ruleComputerStale ?? false);
  const [tool, setTool] = createSignal(options.tool ?? "");
  const [command, setCommand] = createSignal("");
  const [path, setPath] = createSignal("");
  const [effect, setEffect] = createSignal<Rule["effect"]>("ask");
  const addRule = vi.fn(async () => {});
  const onRulesRemove = vi.fn(options.onRulesRemove ?? (async () => {}));
  const patch = (write: Partial<Draft>) => {
    if (write.effect !== undefined) setEffect(write.effect);
    if (write.tool !== undefined) setTool(write.tool);
    if (write.command !== undefined) setCommand(write.command);
    if (write.path !== undefined) setPath(write.path);
  };
  const readiness = (): RuleTargetState =>
    stale() ? "stale" : ruleTargetState(currentBot, target(), computers);
  const view = render(() => (
    <RulesTab
      bot={() => currentBot}
      computers={() => computers}
      boards={() => []}
      isOwner={() => true}
      rules={() => rules}
      memories={() => options.memories ?? memories}
      hosted={() => options.hosted ?? false}
      busy={() => false}
      effect={effect}
      tool={tool}
      command={command}
      path={path}
      ruleComputer={target}
      ruleComputerStale={stale}
      ruleTargetState={readiness}
      chooseRuleTarget={(computer) => {
        setTarget(computer);
        setStale(false);
      }}
      patch={patch}
      addRule={addRule}
      onRulesRemove={onRulesRemove}
      onMemorySave={vi.fn(async () => true)}
      onMemoryRemove={vi.fn(async () => {})}
    />
  ));
  return Object.assign(view, { target, stale, tool, command, path, addRule, onRulesRemove });
}

function addButton(view: { container: HTMLElement }): HTMLButtonElement {
  const button = view.container.querySelector<HTMLButtonElement>(
    'form.bot-form button[type="submit"]',
  );
  if (!button) throw new Error("no Add rule button");
  return button;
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
      { bot: grantedBot, computers: [home, laptop] },
    );
    const names = [...view.container.querySelectorAll(".row__name")].map(
      (node) => node.textContent,
    );
    expect(names).toEqual(["Shell command · My MacBook", "Shell command"]);
  });

  it("binds the chosen Computer instead of sending a Home sentinel", () => {
    const view = renderTab([], {
      bot: grantedBot,
      computers: [home, laptop],
      tool: "shell",
    });
    const select = view.container.querySelector<HTMLSelectElement>('select[name="rule_computer"]');
    expect(select).not.toBeNull();
    expect([...(select?.options ?? [])].map((option) => option.textContent)).toEqual([
      "Studio Laptop (Home)",
      "My MacBook",
    ]);
    expect(select?.value).toBe("p1");
    flush(() => fireEvent.change(select as HTMLSelectElement, { target: { value: "p2" } }));
    expect(view.target()).toBe("p2");
    expect(select?.value).toBe("p2");
  });

  it("keeps the Home Computer explicit on a single-Computer Bot", () => {
    const view = renderTab([], { bot, computers: [home] });
    const select = view.container.querySelector<HTMLSelectElement>('select[name="rule_computer"]');
    expect(select).not.toBeNull();
    expect(select?.value).toBe("p1");
    expect([...(select?.options ?? [])].map((option) => option.textContent)).toEqual([
      "Studio Laptop (Home)",
    ]);
  });

  it("offers a Hosted Bot only the Local Computers it was granted", () => {
    const view = renderTab([], {
      bot: { ...bot, computer: "h1", granted_computers: ["p2"] } as Bot,
      computers: [hostedHome, laptop],
      hosted: true,
      ruleComputer: "p2",
    });
    const select = view.container.querySelector<HTMLSelectElement>('select[name="rule_computer"]');
    expect([...(select?.options ?? [])].map((option) => option.textContent)).toEqual([
      "My MacBook",
    ]);
    expect(view.container.textContent).not.toContain("Neha Cloud");
  });

  it("keeps the add form for an SSH Computer's rules", () => {
    const view = renderTab([], {
      bot: { ...bot, computer: "s1" } as Bot,
      computers: [sshHome],
      hosted: false,
    });
    const select = view.container.querySelector<HTMLSelectElement>('select[name="rule_computer"]');
    expect(select?.value).toBe("s1");
    expect([...(select?.options ?? [])].map((option) => option.textContent)).toEqual([
      "Build Box (Home)",
    ]);
    expect(view.container.textContent).not.toContain(t("bot.rules.hosted"));
  });

  it("shows only the scope the chosen tool reads", () => {
    const shell = renderTab([], { tool: "shell" });
    expect(shell.container.querySelector('[name="rule_command"]')).not.toBeNull();
    expect(shell.container.querySelector('[name="rule_path"]')).toBeNull();
    cleanup();

    const files = renderTab([], { tool: "read_file" });
    expect(files.container.querySelector('[name="rule_path"]')).not.toBeNull();
    expect(files.container.querySelector('[name="rule_command"]')).toBeNull();
    cleanup();

    const none = renderTab([], { tool: "" });
    expect(none.container.querySelector('[name="rule_path"]')).toBeNull();
    expect(none.container.querySelector('[name="rule_command"]')).toBeNull();
    // The old explanation is gone; the boundary note stays only where it says
    // something the form cannot.
    expect(none.container.textContent).not.toContain(t("bot.rules.hint"));
  });

  it("keeps a revoked target's name and draft, and blocks adding", () => {
    const view = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot,
      computers: [home, laptop],
      ruleComputer: "p2",
      ruleComputerStale: true,
      tool: "shell",
    });
    expect(view.container.textContent).toContain("My MacBook · Access revoked");
    expect(view.container.querySelector('input[name="rule_command"]')).not.toBeNull();
    expect(addButton(view).disabled).toBe(true);
  });

  it("still asks for the target again after the grant returns", () => {
    const view = renderTab([], {
      bot: grantedBot,
      computers: [home, laptop],
      ruleComputer: "p2",
      ruleComputerStale: true,
      tool: "shell",
    });
    expect(view.container.textContent).toContain("My MacBook · Confirm again");
    expect(addButton(view).disabled).toBe(true);
    const select = view.container.querySelector<HTMLSelectElement>('select[name="rule_computer"]');
    expect(select?.value).toBe("");
    expect([...(select?.options ?? [])].map((option) => option.value)).toEqual(["", "p1", "p2"]);
    flush(() => fireEvent.change(select as HTMLSelectElement, { target: { value: "p2" } }));
    expect(view.target()).toBe("p2");
    expect(addButton(view).disabled).toBe(false);
  });

  it("says why a saved rule cannot act until the grant returns", () => {
    const revoked = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot,
      computers: [home, laptop],
    });
    expect(revoked.container.textContent).toContain("Computer access revoked · not in effect");
    cleanup();

    const restored = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot: grantedBot,
      computers: [home, laptop],
    });
    expect(restored.container.textContent).not.toContain("not in effect");
    expect(restored.container.textContent).toContain("Shell command · My MacBook");
  });

  it("keeps an MCP rule effective when its row names a Computer without a grant", () => {
    const view = renderTab([rule({ rule: "r1", tool: "search", server: "s1", computer: "p2" })], {
      bot,
      computers: [home, laptop],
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
    });
    expect(view.container.querySelector(".row__name")?.textContent).toBe("s1 · search");
    expect(view.container.textContent).not.toContain("Removed Computer");
    expect(view.container.textContent).not.toContain("not in effect");
  });

  it("uses the app Computer a consent rule names for its name and warning", () => {
    const view = renderTab(
      [rule({ rule: "r1", tool: "app_click", computer: null, app_computer: "p2" })],
      { bot, computers: [home, laptop] },
    );
    expect(view.container.querySelector(".row__name")?.textContent).toContain("My MacBook");
    expect(view.container.textContent).toContain("Computer access revoked · not in effect");
  });

  it("marks a rule whose Computer left and ignores an unanswered list", () => {
    const gone = renderTab([rule({ rule: "r1", tool: "shell", computer: "p9" })], {
      bot,
      computers: [home],
    });
    expect(gone.container.textContent).toContain("Target Computer removed · not in effect");
    cleanup();

    // An empty list is a read still on its way, not evidence of revocation.
    const loading = renderTab([rule({ rule: "r1", tool: "shell", computer: "p9" })], {
      bot,
      computers: [],
      ruleComputer: "p9",
    });
    expect(loading.container.textContent).not.toContain("not in effect");
    expect(loading.container.querySelector(".row__name")?.textContent).toBe("Shell command");
    expect(loading.container.textContent).not.toContain("Removed Computer");
    expect(
      loading.container.querySelector<HTMLSelectElement>('select[name="rule_computer"]')?.disabled,
    ).toBe(true);
  });

  it("marks a Computer that lost its pairing, but not an older answer without the field", () => {
    const unpaired = { ...laptop, paired: false } as Computer;
    const lost = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot: grantedBot,
      computers: [home, unpaired],
    });
    expect(lost.container.textContent).toContain("Target Computer not paired · not in effect");
    cleanup();

    // A Space that predates the field says nothing either way; it is not a
    // revocation.
    const older = renderTab([rule({ rule: "r1", tool: "shell", computer: "p2" })], {
      bot: grantedBot,
      computers: [home, laptop],
    });
    expect(older.container.textContent).not.toContain("not in effect");
  });

  it("names two Computers with one name apart", () => {
    const twin = { ...home, id: "p3", name: "Studio Laptop" } as Computer;
    const view = renderTab([rule({ rule: "r1", tool: "shell", computer: "p3" })], {
      bot: { ...bot, granted_computers: ["p3"] } as Bot,
      computers: [home, twin],
    });
    const options = [
      ...(view.container.querySelector<HTMLSelectElement>('select[name="rule_computer"]')
        ?.options ?? []),
    ].map((option) => option.textContent);
    expect(new Set(options).size).toBe(2);
    expect(options.every((label) => label?.includes("Studio Laptop"))).toBe(true);
    const name = view.container.querySelector(".row__name")?.textContent ?? "";
    expect(name).toContain("Studio Laptop · ");
    expect(name).toContain("p3");
  });

  it("marks an old unbound rule on an SSH Home as not in effect", () => {
    const view = renderTab([rule({ rule: "r1", tool: "shell" })], {
      bot: { ...bot, computer: "s1" } as Bot,
      computers: [sshHome],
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
      { bot, computers: [home] },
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
      { onRulesRemove },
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
      { bot, computers: [home, laptop] },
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
    });
    expect(gone.container.textContent).toContain("Target Computer removed · not in effect");
    cleanup();

    const revoked = renderTab([rule({ rule: "r1", tool: "left_click", computer: "p2" })], {
      bot,
      computers: [home, laptop],
    });
    expect(revoked.container.textContent).toContain("Computer access revoked · not in effect");
    cleanup();

    const unpaired = { ...laptop, paired: false } as Computer;
    const lost = renderTab([rule({ rule: "r1", tool: "left_mouse_up", computer: "p2" })], {
      bot: grantedBot,
      computers: [home, unpaired],
    });
    expect(lost.container.textContent).toContain("Target Computer not paired · not in effect");
  });

  it("warns when a historical screen rule family's Computer is gone, revoked, or unpaired", () => {
    const family = (computer: string) => [
      rule({ rule: "r1", tool: "left_click", computer }),
      rule({ rule: "r2", tool: "double_click", computer }),
    ];

    const gone = renderTab(family("p9"), { bot, computers: [home] });
    expect(gone.container.querySelector(".row__name")?.textContent).toBe(
      "Screen control · Removed Computer",
    );
    expect(gone.container.textContent).toContain("Target Computer removed · not in effect");
    cleanup();

    const revoked = renderTab(family("p2"), { bot, computers: [home, laptop] });
    expect(revoked.container.textContent).toContain("Computer access revoked · not in effect");
    cleanup();

    const unpaired = { ...laptop, paired: false } as Computer;
    const lost = renderTab(family("p2"), { bot: grantedBot, computers: [home, unpaired] });
    expect(lost.container.textContent).toContain("Target Computer not paired · not in effect");
  });
});
