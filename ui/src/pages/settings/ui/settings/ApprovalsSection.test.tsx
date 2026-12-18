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
    onRemoveRule: async () => true,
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
    ).toContain("A review model judges routine external writes");
    expect(available.queryByText(/no usable review model right now/)).toBeNull();
    available.unmount();

    // Selecting Auto when it cannot run keeps the fallback visible beside the
    // choice, before the next visit has to tell the reader.
    const selected = renderSection({ approvalMode: "auto", autoReviewAvailable: false });
    expect(selected.getByRole("alert").textContent).toContain("standard rules apply for now");
  });

  it("explains what Minimal prompts skips and what Auto review judges", () => {
    const view = renderSection({ approvalMode: "standard", autoReviewAvailable: true });
    const label = (name: RegExp) =>
      view.getByRole("radio", { name }).closest("label")?.textContent ?? "";
    // The low-friction mode covers the owner's private containers, not only a
    // 1:1 Chat.
    expect(label(/Minimal prompts/)).toContain("single-owner private Groups or Boards");
    // Minimal prompts still confirms Local changes after reading external content.
    expect(label(/Minimal prompts/)).toContain("Local changes after reading external content");
    // Auto review is also the reviewer for tainted Local changes and the
    // per-machine Ask every time policy.
    expect(label(/Auto review/)).toContain("tainted Local changes");
    expect(label(/Auto review/)).toContain("Ask every time");
    // The model note carries the same scope, not only routine external writes.
    expect(view.container.textContent).toContain(
      "The review model judges routine external writes, tainted Local changes, and actions on a machine set to Ask every time.",
    );
  });
});

describe("ApprovalsSection approval model", () => {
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
    const base = defaults({ account: owner, models, providers, onReviewModel });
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
    expect(view.getByText("Current review model: Mini · Space model")).toBeTruthy();

    flush(() => fireEvent.change(select, { target: { value: "" } }));
    await waitFor(() => expect(onReviewModel).toHaveBeenCalledWith(null));
    await waitFor(() => expect(select.value).toBe(""));
    await waitFor(() =>
      expect(view.getByText("Current review model: Atlas · Default model")).toBeTruthy(),
    );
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
    ["config", "config.toml"],
    ["default", "Default model"],
    ["personal", "your personal model"],
  ])("shows a Member the effective review model and its %s source", (source, label) => {
    const view = renderSection({
      account: member,
      reviewModelEffective: { id: "m1", name: "Claude Haiku", source },
    });
    expect(view.queryByRole("combobox", { name: "Review model" })).toBeNull();
    expect(view.getByText(`Current review model: Claude Haiku · ${label}`)).toBeTruthy();
    expect(view.getByText(/Only the Space Owner or an Admin/)).toBeTruthy();
  });

  it("does not call an older Space's unreported review model absent", () => {
    const view = renderSection({
      account: member,
      autoReviewAvailable: null,
      reviewModelEffective: null,
    });
    expect(view.getByText("This Space does not report its review model.")).toBeTruthy();
    expect(view.queryByText("No usable review model")).toBeNull();
  });

  it("says when the effective review model cannot be called", () => {
    const view = renderSection({
      account: owner,
      autoReviewAvailable: false,
      reviewModelEffective: { id: "m1", name: "Atlas", source: "default" },
    });
    expect(view.getByText("Current review model: Atlas · Default model")).toBeTruthy();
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

describe("ApprovalsSection Local Computers", () => {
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

    // Only the caller's Local Computers get a policy control.
    expect(view.getAllByRole("combobox")).toHaveLength(1);
    const select = view.getByRole("combobox", {
      name: "Execution policy · Workstation",
    }) as HTMLSelectElement;
    expect(select.value).toBe("ask_first");
    const hint = () => view.container.querySelector(".approvals-computer__hint")?.textContent;
    expect(hint()).toBe(
      "One confirmation for each Bot on this computer, then that Bot runs directly.",
    );

    flush(() => fireEvent.change(select, { target: { value: "allow" } }));
    expect(select.value).toBe("allow");
    expect(select.disabled).toBe(true);
    expect(hint()).toContain("Runs your routine actions directly");
    await waitFor(() =>
      expect(onSetExecutionPolicy).toHaveBeenCalledWith(
        expect.objectContaining({ id: "p1" }),
        "allow",
      ),
    );
    settle(false);
    await waitFor(() => expect(select.value).toBe("ask_first"));
    expect(select.disabled).toBe(false);
    expect(hint()).toBe(
      "One confirmation for each Bot on this computer, then that Bot runs directly.",
    );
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
    expect(hint()).toBe("Reads run directly; each command and file write asks first.");
    expect(view.queryByRole("alert")).toBeNull();
  });
});

describe("ApprovalsSection saved rules", () => {
  it("groups rules by Bot and kind, names their Computer and maker, and removes one", async () => {
    const [rules, setRules] = createSignal<Rule[]>([
      rule({ rule: "r1", bot: "b1", user: "u1", effect: "allow", tool: "shell" }),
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
        effect: "allow",
        tool: "run_skill_script",
        command_prefix: null,
        skill: "k1",
        skill_name: "Weekly report",
        script: "report.sh",
      }),
    ]);
    let finishRemove!: () => void;
    const onRemoveRule = vi.fn(
      (id: string) =>
        new Promise<boolean>((resolve) => {
          finishRemove = () => {
            setRules((current) => current.filter((known) => known.rule !== id));
            resolve(true);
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
      onRemoveRule,
    });
    const view = render(() => <ApprovalsSection {...base} rules={rules()} />);

    expect(
      Array.from(view.container.querySelectorAll(".approvals-rules__bot-name")).map(
        (name) => name.textContent,
      ),
    ).toEqual(["Scout", "Nova"]);
    expect(view.getByRole("heading", { name: "Computer rules" })).toBeTruthy();
    expect(view.getByRole("heading", { name: "MCP server rules" })).toBeTruthy();
    expect(view.getByRole("heading", { name: "Skill script rules" })).toBeTruthy();
    expect(view.getByText("Shell command")).toBeTruthy();
    expect(view.getByText('shell commands starting with "git"')).toBeTruthy();
    expect(view.getByText("Computer: Workstation (Home)")).toBeTruthy();
    expect(view.getByText('tool "search" on server "Search"')).toBeTruthy();
    expect(view.getByText("Made by Grace")).toBeTruthy();
    expect(view.getByText("Skill script")).toBeTruthy();
    expect(view.getByText('skill "Weekly report" · script "report.sh"')).toBeTruthy();

    const remove = view.getByRole("button", {
      name: 'Remove the rule for tool "search" on server "Search"',
    }) as HTMLButtonElement;
    flush(() => fireEvent.click(remove));
    // Arming stays local: nothing is removed until the row confirms.
    expect(onRemoveRule).not.toHaveBeenCalled();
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
    expect(onRemoveRule).not.toHaveBeenCalled();

    flush(() =>
      fireEvent.click(
        view.getByRole("button", {
          name: 'Remove the rule for tool "search" on server "Search"',
        }),
      ),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove rule" })));
    await waitFor(() => expect(onRemoveRule).toHaveBeenCalledWith("r2"));
    expect(view.container.querySelector(".row[aria-busy='true']")).toBeTruthy();
    expect(view.getByRole("button", { name: "Remove rule" }).hasAttribute("disabled")).toBe(true);
    expect(view.getByText("Removing…")).toBeTruthy();
    finishRemove();
    await waitFor(() => expect(view.queryByText('tool "search" on server "Search"')).toBeNull());
    expect(view.queryByRole("heading", { name: "MCP server rules" })).toBeNull();
  });

  it("shows the empty state when no rule is saved and reports a refused removal", async () => {
    const emptyView = renderSection({ rules: [], rulesStatus: "ready" });
    expect(emptyView.getByText("No saved rules yet.")).toBeTruthy();
    emptyView.unmount();

    const refused = renderSection({
      rules: [rule({ rule: "r1" })],
      onRemoveRule: async () => false,
    });
    const remove = refused.getByRole("button", { name: /Remove the rule for/ });
    flush(() => fireEvent.click(remove));
    expect(refused.getByRole("button", { name: "Remove rule" })).toBeTruthy();
    flush(() => fireEvent.click(refused.getByRole("button", { name: "Remove rule" })));
    await waitFor(() =>
      expect(refused.getByRole("alert").textContent).toBe("The rule was not removed."),
    );
    expect(refused.getByText("Shell command")).toBeTruthy();
  });
});
