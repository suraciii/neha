import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { type ComponentProps, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  Bot,
  Computer,
  EffectiveReviewModel,
  LocalExecutionPolicy,
  Model,
  Provider,
  ReviewModelSource,
  Rule,
  User,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { botUsageOf } from "@/test/fakeSpace";
import ApprovalsSection from "./ApprovalsSection";

type Props = ComponentProps<typeof ApprovalsSection>;

const owner: Account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" };
const member: Account = { ...owner, is_admin: false, role: "member" };
const users: User[] = [
  { id: "u1", display_name: "Ada", role: "owner", authenticator: false },
  { id: "u2", display_name: "Grace", role: "admin", authenticator: false },
];

function bot(overrides: Partial<Bot> = {}): Bot {
  return {
    id: "b1",
    owner: "u1",
    access: { kind: "owner_only" },
    manage_bots: false,
    name: "Scout",
    computer: "p1",
    chat: "h1",
    created: "2026-01-01T00:00:00.000Z",
    full_access: false,
    grants: [],
    read_grants: [],
    computer_access: {},
    thinking: null,
    model: null,
    response_mode: "mentions",
    usage: botUsageOf(),
    skills: [],
    mcps: [],
    ...overrides,
  };
}

function computer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "p1",
    owner: "u1",
    kind: "local",
    online: true,
    workspace: "/Users/ada",
    name: "Workstation",
    sharing: "exclusive",
    space: false,
    screen: false,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: false,
    supports_cwd: true,
    path_style: "posix",
    ...overrides,
  };
}

function model(overrides: Partial<Model> = {}): Model {
  return {
    id: "m1",
    provider: "v1",
    name: "Atlas",
    display_name: null,
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: false,
    tools: true,
    thinking: null,
    thinking_levels: [],
    is_default: false,
    scope: "space",
    ...overrides,
  };
}

function provider(overrides: Partial<Provider> = {}): Provider {
  return {
    id: "v1",
    protocol: "chat_completions",
    base_url: "http://provider",
    vendor: null,
    name: null,
    enabled: true,
    scope: "space",
    ...overrides,
  };
}

function rule(overrides: Partial<Rule> = {}): Rule {
  return {
    rule: "r1",
    bot: "b1",
    user: "u1",
    seq: "1",
    effect: "allow",
    tool: "shell",
    command_prefix: "git",
    path_prefix: null,
    screen: false,
    ...overrides,
  };
}

function defaults(overrides: Partial<Props> = {}): Props {
  return {
    shown: true,
    account: owner,
    busy: false,
    approvalMode: "standard",
    autoReviewAvailable: null,
    reviewModelConfigured: null,
    reviewModelEffective: null,
    models: [],
    providers: [],
    computers: [],
    bots: [],
    users,
    rules: [],
    rulesStatus: "ready",
    onApprovalMode: async () => true,
    onReviewModel: async () => true,
    onSetExecutionPolicy: async () => true,
    onRefreshRules: async () => {},
    onRemoveRules: async () => true,
    ...overrides,
  };
}

function renderSection(overrides: Partial<Props> = {}) {
  return render(() => <ApprovalsSection {...defaults(overrides)} />);
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
});

describe("ApprovalsSection approval mode", () => {
  it("writes the chosen mode and puts the confirmed one back when refused", async () => {
    const onApprovalMode = vi.fn(async () => false);
    const view = renderSection({ approvalMode: "never_ask", onApprovalMode });
    const standard = view.getByRole("radio", { name: /Standard/ }) as HTMLInputElement;
    const minimal = view.getByRole("radio", { name: /Minimal prompts/ }) as HTMLInputElement;
    expect(standard.checked).toBe(false);
    expect(minimal.checked).toBe(true);

    flush(() => fireEvent.change(standard, { target: { checked: true } }));
    await waitFor(() => expect(onApprovalMode).toHaveBeenCalledWith("standard"));
    await waitFor(() => expect(standard.checked).toBe(false));
    expect(minimal.checked).toBe(true);
    expect(view.getByRole("alert").textContent).toBe("The approval mode was not saved.");
  });

  it("names what Auto review does instead when the Space has no review model", () => {
    const unavailable = renderSection({ approvalMode: "standard", autoReviewAvailable: false });
    expect(
      unavailable.getByRole("radio", { name: /Auto review/ }).closest("label")?.textContent,
    ).toContain("no usable review model right now; standard rules apply for now");
    unavailable.unmount();

    const available = renderSection({ approvalMode: "standard", autoReviewAvailable: true });
    expect(
      available.getByRole("radio", { name: /Auto review/ }).closest("label")?.textContent,
    ).toContain("A review model checks routine writes and changes after reading external content");
    expect(available.queryByText(/no usable review model right now/)).toBeNull();
    available.unmount();

    // Selecting Auto when it cannot run still explains the fallback under the
    // mode, before the next visit has to tell the reader.
    const selected = renderSection({ approvalMode: "auto", autoReviewAvailable: false });
    expect(
      selected.getByRole("radio", { name: /Auto review/ }).closest("label")?.textContent,
    ).toContain("standard rules apply for now");
    expect(selected.getByText("No usable review model")).toBeTruthy();
  });

  it("explains each mode in one short sentence without old copy", () => {
    const view = renderSection({ approvalMode: "standard", autoReviewAvailable: true });
    const label = (name: RegExp) =>
      view.getByRole("radio", { name }).closest("label")?.textContent ?? "";
    expect(label(/Standard/)).toContain(
      "Sandbox, reads, and allowed personal computers run directly; external writes and risky actions ask.",
    );
    expect(label(/Minimal prompts/)).toContain(
      "Skip routine prompts on your own computers and tools in private Chats and solo Groups or Boards; explicit rules and high-risk boundaries still ask.",
    );
    expect(label(/Auto review/)).toContain(
      "A review model checks routine writes and changes after reading external content, asking you when uncertain.",
    );
    expect(view.container.textContent).not.toContain("config.toml");
    expect(view.container.textContent).not.toContain("External writes and this machine ask first.");
  });
});

describe("ApprovalsSection approval model", () => {
  it("shows the model row only when it has something to say", () => {
    const standard = renderSection({
      approvalMode: "standard",
      autoReviewAvailable: true,
      reviewModelEffective: { id: "m1", name: "Atlas", source: "default" },
    });
    expect(standard.queryByRole("combobox", { name: "Review model" })).toBeNull();
    expect(standard.queryByText("Approval model")).toBeNull();
    standard.unmount();

    const configured = renderSection({
      approvalMode: "standard",
      reviewModelConfigured: "m1",
      reviewModelEffective: { id: "m1", name: "Atlas", source: "space" },
    });
    expect(configured.getByText("Approval model")).toBeTruthy();
    expect(configured.getByRole("combobox", { name: "Review model" })).toBeTruthy();
    configured.unmount();

    const auto = renderSection({
      approvalMode: "auto",
      reviewModelEffective: { id: "m1", name: "Atlas", source: "default" },
    });
    expect(auto.getByText("Approval model")).toBeTruthy();
    expect(auto.getByText("Current: Atlas · Default model")).toBeTruthy();
  });

  it("lets an Admin choose, save, and clear a usable Space review Model", async () => {
    const models = [
      model({ id: "m1", name: "Atlas", display_name: null }),
      model({ id: "m2", name: "mini-model", display_name: "Mini" }),
      model({ id: "m3", name: "Personal", scope: "personal" }),
      model({ id: "m4", name: "Paused", provider: "v2" }),
      model({ id: "m5", name: "No tools", tools: false }),
    ];
    const providers = [
      provider(),
      provider({ id: "v2", enabled: false }),
      provider({ id: "vp", scope: "personal" }),
    ];
    const [configured, setConfigured] = createSignal<string | null>(null);
    const [effective, setEffective] = createSignal<EffectiveReviewModel | null>(null);
    const [available, setAvailable] = createSignal(false);
    const onReviewModel = vi.fn(async (next: string | null) => {
      setConfigured(next);
      setAvailable(true);
      setEffective(
        next === null
          ? { id: "m1", name: "Atlas", source: "default" }
          : { id: next, name: next === "m2" ? "Mini" : "Atlas", source: "space" },
      );
      return true;
    });
    const base = defaults({
      account: owner,
      approvalMode: "auto",
      models,
      providers,
      onReviewModel,
    });
    const view = render(() => (
      <ApprovalsSection
        {...base}
        reviewModelConfigured={configured()}
        reviewModelEffective={effective()}
        autoReviewAvailable={available()}
      />
    ));

    expect(view.getByText("No usable review model")).toBeTruthy();
    const select = view.getByRole("combobox", { name: "Review model" }) as HTMLSelectElement;
    expect(Array.from(select.options).map((option) => option.textContent)).toEqual([
      "Follow the automatic choice",
      "Atlas",
      "Mini",
    ]);

    flush(() => fireEvent.change(select, { target: { value: "m2" } }));
    await waitFor(() => expect(onReviewModel).toHaveBeenCalledWith("m2"));
    expect(select.value).toBe("m2");
    await waitFor(() => expect(select.disabled).toBe(false));
    expect(view.getByText("Current: Mini · Space model")).toBeTruthy();

    flush(() => fireEvent.change(select, { target: { value: "" } }));
    await waitFor(() => expect(onReviewModel).toHaveBeenCalledWith(null));
    await waitFor(() => expect(select.value).toBe(""));
    await waitFor(() => expect(view.getByText("Current: Atlas · Default model")).toBeTruthy());
  });

  it("keeps the admin's confirmed choice when the Space refuses the review Model", async () => {
    const onReviewModel = vi.fn(async () => false);
    const view = renderSection({
      account: owner,
      models: [model({ id: "m1" }), model({ id: "m2", name: "Mini" })],
      providers: [provider()],
      reviewModelConfigured: "m1",
      reviewModelEffective: { id: "m1", name: "Atlas", source: "space" },
      onReviewModel,
    });
    const select = view.getByRole("combobox", { name: "Review model" }) as HTMLSelectElement;

    flush(() => fireEvent.change(select, { target: { value: "m2" } }));
    await waitFor(() => expect(onReviewModel).toHaveBeenCalledWith("m2"));
    await waitFor(() => expect(select.value).toBe("m1"));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("The review model was not saved."),
    );
  });

  it.each<[ReviewModelSource, string]>([
    ["space", "Space model"],
    ["config", "Deployment config"],
    ["default", "Default model"],
    ["personal", "your personal model"],
  ])("shows a Member the effective review model and its %s source", (source, label) => {
    const view = renderSection({
      account: member,
      approvalMode: "auto",
      reviewModelEffective: { id: "m1", name: "Claude Haiku", source },
    });
    expect(view.queryByRole("combobox", { name: "Review model" })).toBeNull();
    expect(view.container.textContent).toContain(`Current: Claude Haiku · ${label}`);
    expect(view.container.textContent).toContain("Only an Admin can change this");
    expect(view.container.textContent).not.toContain("config.toml");
  });

  it("does not call an older Space's unreported review model absent", () => {
    const view = renderSection({
      account: member,
      approvalMode: "auto",
      autoReviewAvailable: null,
      reviewModelEffective: null,
    });
    expect(view.container.textContent).toContain("This Space does not report its review model.");
    expect(view.queryByText("No usable review model")).toBeNull();
  });

  it("leaves a Member's model row without value content", () => {
    const view = renderSection({
      account: member,
      approvalMode: "auto",
      reviewModelEffective: { id: "m1", name: "Atlas", source: "space" },
    });
    // The page sheet hides the empty value cell and keeps the note on the
    // whole row; any text or element inside would open the picker's column.
    const value = view.container.querySelector(".approvals-model .detail-row__value");
    expect(value?.matches(":empty")).toBe(true);
  });

  it("says when the effective review model cannot be called", () => {
    const view = renderSection({
      account: owner,
      autoReviewAvailable: false,
      reviewModelEffective: { id: "m1", name: "Atlas", source: "default" },
    });
    expect(view.getByText("Current: Atlas · Default model")).toBeTruthy();
    expect(
      view.getByText(
        "This review model cannot be called right now: its Provider key or runtime is unavailable.",
      ),
    ).toBeTruthy();
  });

  it("names a Member's configured review Model when it is not the effective one", () => {
    const differs = renderSection({
      account: member,
      reviewModelConfigured: "retired-model",
      reviewModelEffective: { id: "m1", name: "Atlas", source: "space" },
    });
    expect(differs.getByText("Configured model: retired-model (not usable now)")).toBeTruthy();
    differs.unmount();

    const same = renderSection({
      account: member,
      reviewModelConfigured: "m1",
      reviewModelEffective: { id: "m1", name: "Atlas", source: "space" },
    });
    expect(same.queryByText(/Configured model:/)).toBeNull();
  });
});

describe("ApprovalsSection Personal computers", () => {
  it("writes a Local Computer's policy with a pending value and rolls back on refusal", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([
      computer({ id: "p1", name: "Workstation", execution_policy: "ask_first" }),
      computer({ id: "h1", kind: "hosted", name: "Hosted Box" }),
      computer({ id: "p2", owner: "u2", name: "Other Box" }),
    ]);
    let accept = false;
    let settle!: (value: boolean) => void;
    const pending = new Promise<boolean>((resolve) => {
      settle = resolve;
    });
    const onSetExecutionPolicy = vi.fn((target: Computer, policy: LocalExecutionPolicy) => {
      if (!accept) return pending;
      setComputers((current) =>
        current.map((known) =>
          known.id === target.id ? { ...known, execution_policy: policy } : known,
        ),
      );
      return Promise.resolve(true);
    });
    const base = defaults({
      account: member,
      computers: computers(),
      onSetExecutionPolicy,
    });
    const view = render(() => <ApprovalsSection {...base} computers={computers()} />);

    expect(view.getByRole("heading", { name: "Personal Computers" })).toBeTruthy();
    // Only the caller's Local Computers get a policy control; the model row
    // stays out of the first screen in Standard mode.
    expect(view.getAllByRole("combobox")).toHaveLength(1);
    const select = view.getByRole("combobox", {
      name: "Execution policy · Workstation",
    }) as HTMLSelectElement;
    expect(select.value).toBe("ask_first");
    const rowName = view.container.querySelector(".approvals-computer__name")?.textContent;
    expect(rowName).toContain("Workstation");
    expect(rowName).toContain("Online");
    const hint = () => view.container.querySelector(".approvals-computer__hint")?.textContent;
    expect(hint()).toBe("Confirm once before each Bot's first use.");

    flush(() => fireEvent.change(select, { target: { value: "allow" } }));
    expect(select.value).toBe("allow");
    expect(select.disabled).toBe(true);
    expect(hint()).toContain(
      "All Bots run directly in your private Chats and solo Groups or Boards.",
    );
    await waitFor(() =>
      expect(onSetExecutionPolicy).toHaveBeenCalledWith(
        expect.objectContaining({ id: "p1" }),
        "allow",
      ),
    );
    settle(false);
    await waitFor(() => expect(select.value).toBe("ask_first"));
    expect(select.disabled).toBe(false);
    expect(hint()).toBe("Confirm once before each Bot's first use.");
    expect(view.getByRole("alert").textContent).toBe("The execution policy was not saved.");

    accept = true;
    flush(() => fireEvent.change(select, { target: { value: "ask_every" } }));
    await waitFor(() =>
      expect(onSetExecutionPolicy).toHaveBeenCalledWith(
        expect.objectContaining({ id: "p1" }),
        "ask_every",
      ),
    );
    await waitFor(() => expect(select.value).toBe("ask_every"));
    expect(hint()).toBe("Reads run directly; writes and commands ask every time.");
    expect(view.queryByRole("alert")).toBeNull();
  });

  it("hides the whole Personal computers block when the reader has none", () => {
    const view = renderSection({
      account: member,
      computers: [
        computer({ id: "h1", kind: "hosted", name: "Hosted Box" }),
        computer({ id: "p2", owner: "u2", name: "Other Box" }),
      ],
    });
    expect(view.queryByText("Personal Computers")).toBeNull();
    expect(view.queryAllByRole("combobox")).toHaveLength(0);
  });
});

describe("ApprovalsSection saved rules", () => {
  it("groups rules by Bot, folds more than one Bot, and removes one rule", async () => {
    const [rules, setRules] = createSignal<Rule[]>([
      rule({
        rule: "r1",
        bot: "b1",
        user: "u1",
        tool: "shell",
        command_prefix: "git",
        computer: "p2",
      }),
      rule({
        rule: "r2",
        bot: "b1",
        user: "u2",
        effect: "ask",
        tool: "search",
        command_prefix: null,
        server: "s1",
        server_name: "Search",
      }),
      rule({
        rule: "r3",
        bot: "b2",
        user: "u1",
        tool: "run_skill_script",
        command_prefix: null,
        skill: "k1",
        skill_name: "Weekly report",
        script: "report.sh",
      }),
    ]);
    let finishRemove!: (removed: boolean) => void;
    const onRemoveRules = vi.fn(
      (ids: string[]) =>
        new Promise<boolean>((resolve) => {
          finishRemove = (removed) => {
            if (removed)
              setRules((current) => current.filter((known) => !ids.includes(known.rule)));
            resolve(removed);
          };
        }),
    );
    const base = defaults({
      account: owner,
      bots: [
        bot({ id: "b1", name: "Scout", computer: "p1" }),
        bot({ id: "b2", name: "Nova", computer: "p2" }),
      ],
      computers: [
        computer({ id: "p1", name: "Workstation" }),
        computer({ id: "p2", name: "Laptop" }),
      ],
      rules: rules(),
      onRemoveRules,
    });
    const view = render(() => <ApprovalsSection {...base} rules={rules()} />);

    // The old category headings are gone; the Bot owns the group.
    expect(view.queryByRole("heading", { name: "Computer rules" })).toBeNull();
    expect(view.queryByRole("heading", { name: "MCP server rules" })).toBeNull();
    expect(view.queryByRole("heading", { name: "Skill script rules" })).toBeNull();
    expect(
      Array.from(view.container.querySelectorAll(".settings-fold__label")).map(
        (label) => label.textContent,
      ),
    ).toEqual(["Scout", "Nova"]);
    expect(
      Array.from(view.container.querySelectorAll(".settings-fold__value")).map(
        (value) => value.textContent,
      ),
    ).toEqual(["2 rules", "1 rule"]);

    const scout = view.getByRole("button", { name: /Scout/ });
    const nova = view.getByRole("button", { name: /Nova/ });
    expect(scout.getAttribute("aria-expanded")).toBe("true");
    expect(nova.getAttribute("aria-expanded")).toBe("false");
    expect(view.getByText("Shell command · git · Laptop")).toBeTruthy();
    expect(view.getByText("Search · search")).toBeTruthy();
    expect(view.queryByText("Weekly report · report.sh")).toBeNull();
    expect(view.getByText("Made by Grace")).toBeTruthy();

    flush(() => fireEvent.click(nova));
    expect(nova.getAttribute("aria-expanded")).toBe("true");
    expect(view.getByText("Weekly report · report.sh")).toBeTruthy();

    const remove = view.getByRole("button", {
      name: 'Remove the rule for tool "search" on server "Search"',
    }) as HTMLButtonElement;
    flush(() => fireEvent.click(remove));
    // Arming stays local: nothing is removed until the row confirms.
    expect(onRemoveRules).not.toHaveBeenCalled();
    const actions = view.container.querySelector<HTMLElement>(".inline-confirm__actions");
    expect(
      Array.from(actions?.querySelectorAll("button") ?? []).map((button) =>
        button.textContent?.trim(),
      ),
    ).toEqual(["Cancel", "Remove rule"]);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel" })));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", {
          name: 'Remove the rule for tool "search" on server "Search"',
        }),
      ),
    );
    expect(onRemoveRules).not.toHaveBeenCalled();

    flush(() =>
      fireEvent.click(
        view.getByRole("button", {
          name: 'Remove the rule for tool "search" on server "Search"',
        }),
      ),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove rule" })));
    await waitFor(() => expect(onRemoveRules).toHaveBeenCalledWith(["r2"]));
    expect(view.container.querySelector(".row[aria-busy='true']")).toBeTruthy();
    expect(view.getByRole("button", { name: "Remove rule" }).hasAttribute("disabled")).toBe(true);
    expect(view.getByText("Removing…")).toBeTruthy();
    finishRemove(true);
    await waitFor(() => expect(view.queryByText("Search · search")).toBeNull());
    expect(view.queryByText("Made by Grace")).toBeNull();
    expect(
      Array.from(view.container.querySelectorAll(".settings-fold__value")).map(
        (value) => value.textContent,
      )[0],
    ).toBe("1 rule");
  });

  it("shows a short single-Bot list flat and folds a longer one", () => {
    const short = renderSection({
      bots: [bot({ id: "b1", name: "Scout" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
      rules: [
        rule({ rule: "r1", tool: "shell", command_prefix: "git" }),
        rule({ rule: "r2", tool: "automation_create", command_prefix: null }),
      ],
    });
    expect(short.container.querySelector(".settings-fold__summary")).toBeNull();
    expect(short.getByRole("heading", { name: "Scout" })).toBeTruthy();
    expect(short.getByText("Shell command · git")).toBeTruthy();
    expect(short.getByText("Create automation")).toBeTruthy();
    short.unmount();

    const long = renderSection({
      bots: [bot({ id: "b1", name: "Scout" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
      rules: Array.from({ length: 6 }, (_, index) =>
        rule({
          rule: `r${index + 1}`,
          tool: "shell",
          command_prefix: `cmd${index + 1}`,
        }),
      ),
    });
    const fold = long.getByRole("button", { name: /Scout/ });
    expect(fold.getAttribute("aria-expanded")).toBe("true");
    expect(long.container.querySelector(".settings-fold__value")?.textContent).toBe("6 rules");
    expect(long.getByText("Shell command · cmd1")).toBeTruthy();
  });

  it("folds old screen tools into one family and removes it in one batch", async () => {
    let settle!: (removed: boolean) => void;
    const onRemoveRules = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          settle = resolve;
        }),
    );
    const view = renderSection({
      account: owner,
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
      rules: [
        rule({ rule: "r1", tool: "left_click", command_prefix: null }),
        rule({ rule: "r2", tool: "double_click", command_prefix: null }),
      ],
      onRemoveRules,
    });

    expect(
      [...view.container.querySelectorAll(".approvals-rules .row__name")].map(
        (node) => node.textContent,
      ),
    ).toEqual(["Screen control"]);
    const remove = view.getByRole("button", {
      name: "Remove the rules for Screen control",
    }) as HTMLButtonElement;
    flush(() => fireEvent.click(remove));
    expect(onRemoveRules).not.toHaveBeenCalled();
    const confirm = view.getByRole("button", { name: "Remove rules" }) as HTMLButtonElement;
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(onRemoveRules).toHaveBeenCalledWith(["r1", "r2"]));
    expect(view.container.querySelector(".row[aria-busy='true']")).toBeTruthy();
    expect(view.getByRole("button", { name: "Remove rules" }).hasAttribute("disabled")).toBe(true);

    settle(false);
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("The rule was not removed."),
    );
    expect(view.getByText("Screen control")).toBeTruthy();
    expect(view.queryByRole("button", { name: "Remove rules" })).toBeNull();
    expect(view.getByRole("button", { name: "Remove the rules for Screen control" })).toBeTruthy();
  });

  it("folds an unbound screen rule with the same Bot's Home-bound screen rule", () => {
    const view = renderSection({
      account: owner,
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
      rules: [
        rule({
          rule: "r1",
          bot: "b1",
          tool: "left_click",
          command_prefix: null,
          computer: null,
        }),
        rule({
          rule: "r2",
          bot: "b1",
          tool: "screenshot",
          command_prefix: null,
          screen: true,
          computer: "p1",
        }),
      ],
    });

    expect(
      [...view.container.querySelectorAll(".approvals-rules .row__name")].map(
        (node) => node.textContent,
      ),
    ).toEqual(["Screen control"]);
  });

  it("shows the empty state when no rule is saved and reports a refused removal", async () => {
    const emptyView = renderSection({ rules: [], rulesStatus: "ready" });
    expect(emptyView.getByText("No saved rules yet.")).toBeTruthy();
    emptyView.unmount();

    const refused = renderSection({
      rules: [rule({ rule: "r1" })],
      onRemoveRules: async () => false,
    });
    const remove = refused.getByRole("button", { name: /Remove the rule for/ });
    flush(() => fireEvent.click(remove));
    expect(refused.getByRole("button", { name: "Remove rule" })).toBeTruthy();
    flush(() => fireEvent.click(refused.getByRole("button", { name: "Remove rule" })));
    await waitFor(() =>
      expect(refused.getByRole("alert").textContent).toBe("The rule was not removed."),
    );
    expect(refused.getByText("Shell command · git")).toBeTruthy();
  });
});
