import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Commands, Computer, MemoryList, Rule } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { FakeCommands, space } from "@/test/fakeSpace";
import { emptyStandingWork } from "../../model/standing";
import BotPanel from "../BotPanel";

const memories = (): MemoryList => ({ entries: [], used: {}, limits: {} });

const localBot = { ...space.bot, computer: space.computer.id } as Bot;
const grantedBot = {
  ...localBot,
  granted_computers: [space.otherComputer.id],
} as Bot;

interface PanelOptions {
  bot?: Bot;
  computers?: Computer[];
  onRuleAdd?: () => boolean | void | Promise<boolean | void>;
  rules?: Rule[];
  onRulesRemove?: (rules: string[]) => unknown;
}

function renderPanel(options: PanelOptions = {}) {
  const commands = new FakeCommands() as unknown as Commands;
  const [bot, setBot] = createSignal(options.bot ?? grantedBot);
  const [computers, setComputers] = createSignal(
    options.computers ?? [space.computer, space.otherComputer],
  );
  const computer = () => computers().find((known) => known.id === bot().computer) ?? null;
  const onRuleAdd = vi.fn(options.onRuleAdd ?? (async () => {}));
  const onRulesRemove = vi.fn(options.onRulesRemove ?? (async () => {}));
  const view = render(() => (
    <BotPanel
      initialTab="rules"
      account={space.account}
      boards={[]}
      commands={commands}
      bot={bot()}
      computer={computer()}
      computers={computers()}
      models={[]}
      providers={[]}
      rules={options.rules ?? []}
      memories={memories()}
      users={[]}
      skills={[]}
      mcps={[]}
      status="idle"
      activity={null}
      busy={false}
      error={null}
      onClose={() => {}}
      onRename={async () => true}
      onDescription={async () => true}
      onInstructions={async () => true}
      onPicture={async () => true}
      onPrimaryBot={async () => true}
      onAccess={() => {}}
      onResponseMode={async () => true}
      onManagePlugins={() => {}}
      onRequestDelete={() => {}}
      onModel={async () => true}
      onGrantAdd={() => {}}
      onGrantRemove={() => {}}
      onReadGrantAdd={() => {}}
      onReadGrantRemove={() => {}}
      onFullAccess={() => {}}
      onMove={() => {}}
      onReset={() => {}}
      onRuleAdd={onRuleAdd}
      onRulesRemove={onRulesRemove}
      onMemoryRemove={() => {}}
      onMemorySave={async () => true}
      standing={emptyStandingWork()}
      onStandingLoad={() => {}}
      onStandingHistory={() => {}}
      onStandingPause={() => {}}
      onStandingRun={() => {}}
      onStandingRemove={async () => {}}
      onStandingEdit={() => {}}
      notificationBusy={() => false}
      notificationMuted={() => false}
      onNotificationMute={async () => true}
      groupIds={[]}
    />
  ));
  return Object.assign(view, { setBot, setComputers, onRuleAdd, onRulesRemove });
}

function select(view: { container: HTMLElement }, name: string): HTMLSelectElement {
  const control = view.container.querySelector<HTMLSelectElement>(`select[name="${name}"]`);
  if (!control) throw new Error(`no ${name} select`);
  return control;
}

function input(view: { container: HTMLElement }, name: string): HTMLInputElement {
  const field = view.container.querySelector<HTMLInputElement>(`input[name="${name}"]`);
  if (!field) throw new Error(`no ${name} input`);
  return field;
}

function choose(view: { container: HTMLElement }, name: string, value: string): void {
  flush(() => fireEvent.change(select(view, name), { target: { value } }));
}

function type(view: { container: HTMLElement }, name: string, value: string): void {
  flush(() => fireEvent.input(input(view, name), { target: { value } }));
}

function addButton(view: { container: HTMLElement }): HTMLButtonElement {
  const button = view.container.querySelector<HTMLButtonElement>(
    'form.bot-form button[type="submit"]',
  );
  if (!button) throw new Error("no Add rule button");
  return button;
}

function submit(view: { container: HTMLElement }): void {
  const form = view.container.querySelector("form.bot-form");
  if (!form) throw new Error("no rule form");
  fireEvent.submit(form);
}

// Back to the settings home, then into Approval rules again: the RulesTab
// unmounts and remounts while the panel keeps the draft that owns the target.
function reopenRules(view: { container: HTMLElement }): void {
  flush(() => fireEvent.click(view.container.querySelector("[data-bot-back]") as HTMLElement));
  flush(() =>
    fireEvent.click(view.container.querySelector('[data-bot-tab="rules"]') as HTMLElement),
  );
}

beforeAll(() => setLocale("en-US"));
beforeEach(() => {
  setLocale("en-US");
  space.reset();
});
afterEach(cleanup);

describe("the Approval rules form", () => {
  it("keeps its target and draft when access is lost on another tab", async () => {
    const view = renderPanel();
    await waitFor(() => expect(select(view, "rule_computer").value).toBe("p1"));

    choose(view, "rule_computer", "p9");
    choose(view, "rule_tool", "write_file");
    type(view, "rule_path", "/data");

    // The owner visits another settings page while another client removes the
    // grant. The form remounts on return with the same target and scope.
    flush(() => fireEvent.click(view.container.querySelector("[data-bot-back]") as HTMLElement));
    view.setBot({ ...grantedBot, granted_computers: [] });
    reopenRules(view);
    await waitFor(() => expect(input(view, "rule_path").value).toBe("/data"));

    expect(view.container.querySelector(".banner--warning")?.textContent).toContain(
      "Access revoked",
    );
    expect(addButton(view).disabled).toBe(true);

    // A restored grant is a fresh authorization, not a confirmation: the owner
    // chooses the target again, and only then can the rule be added.
    view.setBot(grantedBot);
    await waitFor(() =>
      expect(view.container.querySelector(".banner--warning")?.textContent).toContain(
        "Confirm again",
      ),
    );
    expect(addButton(view).disabled).toBe(true);
    choose(view, "rule_computer", "p9");
    await waitFor(() => expect(addButton(view).disabled).toBe(false));

    submit(view);
    await waitFor(() => expect(view.onRuleAdd).toHaveBeenCalledTimes(1));
    expect(view.onRuleAdd).toHaveBeenCalledWith({
      effect: "ask",
      tool: "write_file",
      command_prefix: null,
      path_prefix: "/data",
      computer: "p9",
    });
  });

  it("submits only the current tool's scope and keeps it across Computers", async () => {
    const view = renderPanel();
    await waitFor(() => expect(select(view, "rule_computer").value).toBe("p1"));

    choose(view, "rule_tool", "shell");
    type(view, "rule_command", "git");
    choose(view, "rule_tool", "read_file");
    expect(view.container.querySelector('[name="rule_command"]')).toBeNull();
    type(view, "rule_path", "/data");

    // Choosing another Computer keeps what the owner typed for this one.
    choose(view, "rule_computer", "p9");
    expect(input(view, "rule_path").value).toBe("/data");

    submit(view);
    await waitFor(() => expect(view.onRuleAdd).toHaveBeenCalledTimes(1));
    expect(view.onRuleAdd).toHaveBeenCalledWith({
      effect: "ask",
      tool: "read_file",
      command_prefix: null,
      path_prefix: "/data",
      computer: "p9",
    });
  });

  it("binds an SSH Home in the command it sends", async () => {
    const ssh = { ...space.computer, id: "s1", kind: "ssh", name: "Build Box" } as Computer;
    const sshBot = { ...localBot, computer: "s1" } as Bot;
    const view = renderPanel({ bot: sshBot, computers: [ssh] });
    await waitFor(() => expect(select(view, "rule_computer").value).toBe("s1"));

    choose(view, "rule_tool", "shell");
    type(view, "rule_command", "git");
    submit(view);

    await waitFor(() => expect(view.onRuleAdd).toHaveBeenCalledTimes(1));
    expect(view.onRuleAdd).toHaveBeenCalledWith({
      effect: "ask",
      tool: "shell",
      command_prefix: "git",
      path_prefix: null,
      computer: "s1",
    });
  });

  it("starts another Bot from its own Home, never the last draft", async () => {
    const view = renderPanel();
    await waitFor(() => expect(select(view, "rule_computer").value).toBe("p1"));

    choose(view, "rule_computer", "p9");
    choose(view, "rule_tool", "shell");
    type(view, "rule_command", "git");

    view.setBot({ ...space.otherBot, computer: "p1" } as Bot);
    await waitFor(() => expect(select(view, "rule_computer").value).toBe("p1"));
    expect(select(view, "rule_tool").value).toBe("");
    expect(view.container.querySelector('[name="rule_command"]')).toBeNull();
  });

  it("asks again when the Bot's Home moves away from the bound Computer", async () => {
    const view = renderPanel();
    await waitFor(() => expect(select(view, "rule_computer").value).toBe("p1"));
    choose(view, "rule_tool", "shell");
    type(view, "rule_command", "git");

    // The Bot moves to p9 while p1 stays granted. The draft keeps p1, so a
    // later add cannot quietly become a rule for the new Home.
    view.setBot({ ...grantedBot, computer: "p9", granted_computers: ["p1"] } as Bot);
    await waitFor(() =>
      expect(view.container.querySelector(".banner--warning")?.textContent).toContain(
        "Confirm again",
      ),
    );
    expect(select(view, "rule_computer").value).toBe("");
    expect(addButton(view).disabled).toBe(true);
    expect(input(view, "rule_command").value).toBe("git");
  });

  it("waits for the Computer read before it marks anything lost", async () => {
    const view = renderPanel({ computers: [] });
    expect(view.container.querySelector(".banner--warning")).toBeNull();
    expect(view.container.querySelector("form.bot-form")).toBeNull();

    view.setComputers([space.computer, space.otherComputer]);
    await waitFor(() => expect(select(view, "rule_computer").value).toBe("p1"));
    expect(view.container.querySelector(".banner--warning")).toBeNull();
  });

  it("keeps the draft when the Space refuses the rule", async () => {
    const view = renderPanel({ onRuleAdd: async () => false });
    await waitFor(() => expect(select(view, "rule_computer").value).toBe("p1"));
    choose(view, "rule_tool", "write_file");
    type(view, "rule_path", "/data");

    submit(view);
    await waitFor(() => expect(view.onRuleAdd).toHaveBeenCalledTimes(1));

    // The answer is an explicit false: the Space kept the rule out, so the
    // scope the owner typed stays on screen for the next try.
    expect(select(view, "rule_tool").value).toBe("write_file");
    expect(input(view, "rule_path").value).toBe("/data");
    expect(addButton(view).disabled).toBe(false);
  });

  it("keeps a newer Bot's draft when an older write lands late", async () => {
    let finish!: (saved: boolean) => void;
    const view = renderPanel({
      onRuleAdd: () =>
        new Promise<boolean>((resolve) => {
          finish = resolve;
        }),
    });
    await waitFor(() => expect(select(view, "rule_computer").value).toBe("p1"));
    choose(view, "rule_tool", "write_file");
    type(view, "rule_path", "/old");
    submit(view);

    // Another Bot opens while the write is still on its way, and the owner
    // starts a new draft there.
    view.setBot({ ...space.otherBot, computer: "p1" } as Bot);
    await waitFor(() => expect(select(view, "rule_computer").value).toBe("p1"));
    choose(view, "rule_tool", "read_file");
    type(view, "rule_path", "/new");

    finish(true);
    await waitFor(() => expect(view.onRuleAdd).toHaveBeenCalledTimes(1));
    // The late success belongs to the page the User left.
    expect(input(view, "rule_path").value).toBe("/new");
    expect(select(view, "rule_tool").value).toBe("read_file");
  });
});

describe("the Approval rules list", () => {
  it("folds old screen tools into one family and removes them in one batch", async () => {
    const onRulesRemove = vi.fn(async () => {});
    const view = renderPanel({
      rules: [
        {
          rule: "r1",
          bot: localBot.id,
          user: space.account.id,
          effect: "ask",
          tool: "left_click",
          command_prefix: null,
          path_prefix: null,
          screen: false,
          seq: "1",
        },
        {
          rule: "r2",
          bot: localBot.id,
          user: space.account.id,
          effect: "ask",
          tool: "double_click",
          command_prefix: null,
          path_prefix: null,
          screen: false,
          seq: "2",
        },
      ],
      onRulesRemove,
    });

    await waitFor(() =>
      expect(
        [...view.container.querySelectorAll(".row__name")].map((node) => node.textContent),
      ).toEqual(["Screen control"]),
    );
    const remove = view.getByRole("button", {
      name: "Remove the rules for Screen control",
    }) as HTMLButtonElement;
    flush(() => fireEvent.click(remove));
    await waitFor(() => expect(onRulesRemove).toHaveBeenCalledWith(["r1", "r2"]));
  });
});
