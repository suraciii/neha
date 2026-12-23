import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { type ComponentProps, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  ApprovalExceptionView,
  Bot,
  Computer,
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
    name: "Vendor",
    kind: "openai",
    base_url: "https://example.test",
    protocol: "chat_completions",
    models: [],
    has_key: true,
    enabled: true,
    scope: "space",
    ...overrides,
  } as Provider;
}

function exception(overrides: Partial<ApprovalExceptionView> = {}): ApprovalExceptionView {
  return {
    id: "builtin:payments",
    effect: "ask",
    text: "",
    enabled: true,
    created_at: 0,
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
    approvalExceptions: [exception()],
    models: [],
    providers: [],
    computers: [],
    bots: [],
    users,
    rules: [],
    rulesStatus: "ready",
    soloLocal: false,
    onApprovalMode: async () => true,
    onReviewModel: async () => true,
    onAddException: async () => true,
    onRemoveException: async () => true,
    onToggleException: async () => true,
    onOpenComputer: () => {},
    onSetExecutionPolicy: async () => true,
    onRefreshRules: async () => {},
    onRemoveRules: async () => true,
    onAddRule: async () => true,
    ...overrides,
  };
}

function renderSection(overrides: Partial<Props> = {}) {
  return render(() => <ApprovalsSection {...defaults(overrides)} />);
}

function settingsGroup(view: ReturnType<typeof renderSection>, title: string): HTMLElement {
  const heading = view.getByRole("heading", { name: title });
  const group = heading.closest<HTMLElement>(".settings-group");
  if (!group) throw new Error(`no "${title}" settings group`);
  return group;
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
    ).toContain("AI checks routine work; asks when unsure");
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

  it("orders modes monotonically and explains each in one short line", () => {
    const view = renderSection({ approvalMode: "standard", autoReviewAvailable: true });
    const radios = view.getAllByRole("radio") as HTMLInputElement[];
    expect(radios.map((radio) => radio.value)).toEqual(["standard", "auto", "never_ask"]);
    const label = (name: RegExp) =>
      view.getByRole("radio", { name }).closest("label")?.textContent ?? "";
    expect(label(/Standard/)).toContain("Ask before external or risky actions");
    expect(label(/Auto review/)).toContain("AI checks routine work; asks when unsure");
    expect(label(/Minimal prompts/)).toContain("Run routine work directly; keep key safeguards");
    expect(view.container.textContent).not.toContain("config.toml");
    expect(view.container.textContent).not.toContain("Plugins & tools");
    // Approval modes use a fieldset + native radios rather than role="radiogroup"
    // wrapping nested selects or buttons.
    expect(view.container.querySelector('[role="radiogroup"]')).toBeNull();
  });
});

describe("ApprovalsSection approval model", () => {
  it("keeps the review model out of Standard and selects it inline under Auto review", async () => {
    const standard = renderSection({
      approvalMode: "standard",
      autoReviewAvailable: true,
      reviewModelConfigured: "m1",
      reviewModelEffective: { id: "m1", name: "Atlas", source: "default" },
    });
    expect(standard.queryByText("Approval model")).toBeNull();
    expect(standard.queryByRole("combobox", { name: "Review model" })).toBeNull();
    standard.unmount();

    const onReviewModel = vi.fn(async () => true);
    const auto = renderSection({
      approvalMode: "auto",
      models: [
        model({ id: "m1", name: "Atlas", display_name: "Atlas" }),
        model({ id: "m2", name: "mini", display_name: "Mini" }),
      ],
      providers: [provider()],
      reviewModelEffective: { id: "m1", name: "Atlas", source: "default" },
      onReviewModel,
    });
    expect(auto.getByText("Approval model")).toBeTruthy();
    expect(auto.getByText("Space-wide")).toBeTruthy();
    expect(auto.getByText("Current: Atlas · Default model")).toBeTruthy();
    const select = auto.getByRole("combobox", { name: "Review model" }) as HTMLSelectElement;
    expect([...select.options].map((option) => option.value)).toEqual(["", "m1", "m2"]);
    flush(() => fireEvent.change(select, { target: { value: "m2" } }));
    await waitFor(() => expect(onReviewModel).toHaveBeenCalledWith("m2"));
  });

  it("restores the confirmed review model and says so when saving is refused", async () => {
    const onReviewModel = vi.fn(async () => false);
    const view = renderSection({
      approvalMode: "auto",
      models: [model({ id: "m2", name: "mini", display_name: "Mini" })],
      providers: [provider()],
      reviewModelConfigured: "m2",
      reviewModelEffective: { id: "m2", name: "Mini", source: "space" },
      onReviewModel,
    });
    const select = view.getByRole("combobox", { name: "Review model" }) as HTMLSelectElement;
    expect(select.value).toBe("m2");
    flush(() => fireEvent.change(select, { target: { value: "" } }));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("The review model was not saved."),
    );
    expect(select.value).toBe("m2");
  });

  it("keeps a configured review Model that is no longer usable in the picker", () => {
    const view = renderSection({
      approvalMode: "auto",
      models: [model({ id: "m1", name: "Atlas" })],
      providers: [provider()],
      reviewModelConfigured: "retired-model",
      reviewModelEffective: { id: "m1", name: "Atlas", source: "space" },
    });
    const select = view.getByRole("combobox", { name: "Review model" }) as HTMLSelectElement;
    expect(select.value).toBe("retired-model");
    expect(
      [...select.options].some(
        (option) => option.textContent === "Configured model: retired-model (not usable now)",
      ),
    ).toBe(true);
    expect(
      view.getAllByText("Configured model: retired-model (not usable now)").length,
    ).toBeGreaterThan(0);
  });

  it("omits the Space-wide badge in a solo Local Space", () => {
    const view = renderSection({
      approvalMode: "auto",
      soloLocal: true,
      models: [model()],
      providers: [provider()],
    });
    expect(view.getByRole("combobox", { name: "Review model" })).toBeTruthy();
    expect(view.queryByText("Space-wide")).toBeNull();
  });

  it.each<[ReviewModelSource, string]>([
    ["space", "Space model"],
    ["config", "Deployment config"],
    ["default", "Default model"],
    ["personal", "your personal model"],
  ])("shows everyone the effective review model and its %s source", (source, label) => {
    const view = renderSection({
      account: member,
      approvalMode: "auto",
      reviewModelEffective: { id: "m1", name: "Claude Haiku", source },
    });
    expect(view.queryByRole("combobox", { name: "Review model" })).toBeNull();
    expect(view.container.textContent).toContain(`Current: Claude Haiku · ${label}`);
    // The Space's choice is not a Member's to change, and the pane does not
    // rub that in: the row simply reports and offers no way out.
    expect(view.container.textContent).not.toContain("Only an Admin can change this");
    expect(view.queryByRole("button", { name: "Open model settings" })).toBeNull();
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

  it("names the effective review Model by its display name", () => {
    const view = renderSection({
      account: member,
      approvalMode: "auto",
      models: [model({ id: "m1", name: "mini-model", display_name: "Mini" })],
      reviewModelEffective: { id: "m1", name: "mini-model", source: "space" },
    });
    expect(view.container.textContent).toContain("Current: Mini · Space model");
  });

  it("says when the effective review model cannot be called", () => {
    const view = renderSection({
      approvalMode: "auto",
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

  it("names the configured review Model when it is not the effective one", () => {
    const differs = renderSection({
      account: member,
      approvalMode: "auto",
      reviewModelConfigured: "retired-model",
      reviewModelEffective: { id: "m1", name: "Atlas", source: "space" },
    });
    expect(differs.getByText("Configured model: retired-model (not usable now)")).toBeTruthy();
    differs.unmount();

    const same = renderSection({
      account: member,
      approvalMode: "auto",
      reviewModelConfigured: "m1",
      reviewModelEffective: { id: "m1", name: "Atlas", source: "space" },
    });
    expect(same.queryByText(/Configured model:/)).toBeNull();
  });
});

describe("ApprovalsSection exceptions", () => {
  it("toggles the built-in payment confirmation through the Space", async () => {
    const [exceptions, setExceptions] = createSignal([exception()]);
    const onToggleException = vi.fn(async (id: string, enabled: boolean) => {
      setExceptions((current) =>
        current.map((entry) => (entry.id === id ? { ...entry, enabled } : entry)),
      );
      return true;
    });
    const view = render(() => (
      <ApprovalsSection {...defaults({ approvalExceptions: exceptions(), onToggleException })} />
    ));
    const payments = view.getByRole("switch", {
      name: "Payments, orders, or transfers",
    }) as HTMLInputElement;
    expect(payments.checked).toBe(true);
    flush(() => fireEvent.click(payments));
    await waitFor(() => expect(onToggleException).toHaveBeenCalledWith("builtin:payments", false));
    await waitFor(() => expect(payments.checked).toBe(false));
  });

  it("adds a custom Always ask me rule inline with Enter and a 200-character limit", async () => {
    const onAddException = vi.fn(async () => true);
    const view = renderSection({ onAddException });
    const ask = settingsGroup(view, "Always ask me");
    expect(ask.textContent).toContain("Payments, orders, or transfers");

    flush(() => fireEvent.click(within(ask).getByRole("button", { name: "+ Add" })));
    const input = ask.querySelector<HTMLInputElement>('input[name="approval_exception_ask"]');
    if (!input) throw new Error("no Always ask me input");
    expect(input.maxLength).toBe(200);
    expect(ask.textContent).toContain("Up to 200 characters.");
    fireEvent.input(input, { target: { value: "  Ask before emailing clients  " } });
    flush();
    flush(() => fireEvent.keyDown(input, { key: "Enter" }));
    await waitFor(() =>
      expect(onAddException).toHaveBeenCalledWith("ask", "Ask before emailing clients"),
    );
    await waitFor(() =>
      expect(ask.querySelector('input[name="approval_exception_ask"]')).toBeNull(),
    );
  });

  it("refuses a rule longer than 200 characters and keeps the draft on refusal", async () => {
    const onAddException = vi.fn(async () => false);
    const view = renderSection({ onAddException });
    const ask = settingsGroup(view, "Always ask me");
    flush(() => fireEvent.click(within(ask).getByRole("button", { name: "+ Add" })));
    const input = ask.querySelector<HTMLInputElement>('input[name="approval_exception_ask"]');
    if (!input) throw new Error("no Always ask me input");

    fireEvent.input(input, { target: { value: "a".repeat(201) } });
    flush();
    flush(() => fireEvent.keyDown(input, { key: "Enter" }));
    expect(onAddException).not.toHaveBeenCalled();
    expect(view.getByRole("alert").textContent).toBe("Keep it to 200 characters or fewer.");

    fireEvent.input(input, { target: { value: "Ask before sending files" } });
    flush();
    flush(() => fireEvent.click(within(ask).getByRole("button", { name: "Save" })));
    await waitFor(() =>
      expect(onAddException).toHaveBeenCalledWith("ask", "Ask before sending files"),
    );
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("The rule was not saved."),
    );
    expect(input.value).toBe("Ask before sending files");
  });

  it("nests Extra allow rules inside Auto review and hides the empty add control in other modes", async () => {
    const standardEmpty = renderSection({ approvalMode: "standard" });
    expect(standardEmpty.queryByText("Extra allow rules")).toBeNull();
    expect(standardEmpty.queryByRole("button", { name: "Switch to Auto review" })).toBeNull();
    standardEmpty.unmount();

    const [exceptions, setExceptions] = createSignal([exception()]);
    const onAddException = vi.fn(async (effect: "ask" | "allow", text: string) => {
      setExceptions((current) => [
        ...current,
        exception({ id: "e1", effect, text, created_at: 1 }),
      ]);
      return true;
    });
    const autoView = render(() => (
      <ApprovalsSection
        {...defaults({
          approvalMode: "auto",
          approvalExceptions: exceptions(),
          onAddException,
        })}
      />
    ));
    const nested = autoView.container.querySelector<HTMLElement>(".approvals-auto-allow");
    if (!nested) throw new Error("no Extra allow rules block inside Auto review");
    flush(() => fireEvent.click(within(nested).getByRole("button", { name: "+ Add" })));
    const input = nested.querySelector<HTMLInputElement>('input[name="approval_exception_allow"]');
    if (!input) throw new Error("no Extra allow input");
    fireEvent.input(input, { target: { value: "Routine status updates" } });
    flush();
    flush(() => fireEvent.keyDown(input, { key: "Enter" }));
    await waitFor(() =>
      expect(onAddException).toHaveBeenCalledWith("allow", "Routine status updates"),
    );
    await waitFor(() => expect(nested.textContent).toContain("Routine status updates"));
  });

  it("keeps saved Extra allow rules visible with a Switch to Auto review button outside Auto review", async () => {
    const existing = [
      exception(),
      exception({ id: "e1", effect: "allow", text: "Send routine status updates", created_at: 1 }),
    ];
    const onApprovalMode = vi.fn(async () => true);
    const standard = renderSection({
      approvalMode: "standard",
      approvalExceptions: existing,
      onApprovalMode,
    });
    expect(standard.getByText("Send routine status updates")).toBeTruthy();
    flush(() => fireEvent.click(standard.getByRole("button", { name: "Switch to Auto review" })));
    await waitFor(() => expect(onApprovalMode).toHaveBeenCalledWith("auto"));
    standard.unmount();

    const auto = renderSection({ approvalMode: "auto", approvalExceptions: existing });
    expect(auto.queryByRole("button", { name: "Switch to Auto review" })).toBeNull();
  });

  it("removes custom exceptions and keeps the row when the Space refuses", async () => {
    const exceptions = [
      exception(),
      exception({ id: "e1", effect: "ask", text: "Ask before deleting files", created_at: 1 }),
      exception({
        id: "e2",
        effect: "allow",
        text: "Allow routine status messages",
        created_at: 2,
      }),
    ];
    const onRemoveException = vi.fn(async () => false);
    const view = renderSection({
      approvalMode: "auto",
      approvalExceptions: exceptions,
      onRemoveException,
    });
    const ask = settingsGroup(view, "Always ask me");
    const askRow = within(ask).getByText("Ask before deleting files").closest<HTMLElement>(".row");
    if (!askRow) throw new Error("no custom ask row");
    flush(() => fireEvent.click(within(askRow).getByRole("button", { name: "Remove rule" })));
    await waitFor(() => expect(onRemoveException).toHaveBeenCalledWith("e1"));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("The rule was not removed."),
    );
    expect(within(ask).getByText("Ask before deleting files")).toBeTruthy();

    expect(view.getByText("Allow routine status messages")).toBeTruthy();
  });

  it("shows Remembered allowances only when deterministic allow rules exist and removes rules with confirmation", async () => {
    const empty = renderSection({ rules: [] });
    expect(empty.queryByRole("heading", { name: "Remembered allowances" })).toBeNull();
    empty.unmount();

    let settle!: (removed: boolean) => void;
    const onRemoveRules = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          settle = resolve;
        }),
    );
    const view = renderSection({
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
      rules: [
        rule({
          rule: "r1",
          user: "u2",
          effect: "allow",
          tool: "shell",
          command_prefix: "git",
          computer: "p2",
        }),
        rule({
          rule: "r2",
          effect: "ask",
          tool: "shell",
          command_prefix: "docker",
        }),
      ],
      onRemoveRules,
    });
    const ask = settingsGroup(view, "Always ask me");
    const remembered = settingsGroup(view, "Remembered allowances");
    expect(within(ask).getByText("Shell command · docker")).toBeTruthy();
    expect(within(remembered).getByText("Shell command · git · Removed Computer")).toBeTruthy();
    expect(within(remembered).getByText("Scout")).toBeTruthy();
    expect(within(remembered).getByText("Made by Grace")).toBeTruthy();
    expect(within(remembered).getByText("Target Computer removed · not in effect")).toBeTruthy();

    const remove = within(remembered).getByRole("button", {
      name: "Remove the rule for Shell command · git · Removed Computer",
    }) as HTMLButtonElement;
    flush(() => fireEvent.click(remove));
    expect(onRemoveRules).not.toHaveBeenCalled();
    const confirm = within(remembered).getByRole("button", { name: "Remove rule" });
    flush(() => fireEvent.click(confirm));
    await waitFor(() => expect(onRemoveRules).toHaveBeenCalledWith(["r1"]));
    expect(remembered.querySelector(".row[aria-busy='true']")).toBeTruthy();
    expect(within(remembered).getByText("Removing…")).toBeTruthy();
    settle(true);
    await waitFor(() =>
      expect(
        within(remembered).getByRole("button", {
          name: "Remove the rule for Shell command · git · Removed Computer",
        }),
      ).toBeTruthy(),
    );
    expect(within(remembered).queryByText("Removing…")).toBeNull();
  });

  it("folds a screen-rule family and reports a refused removal", async () => {
    const onRemoveRules = vi.fn(async () => false);
    const view = renderSection({
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
      rules: [
        rule({ rule: "r1", tool: "left_click", screen: true, command_prefix: null }),
        rule({ rule: "r2", tool: "double_click", screen: true, command_prefix: null }),
      ],
      onRemoveRules,
    });
    const remembered = settingsGroup(view, "Remembered allowances");
    expect(within(remembered).getByText("Screen control")).toBeTruthy();
    const remove = within(remembered).getByRole("button", {
      name: "Remove the rules for Screen control",
    });
    flush(() => fireEvent.click(remove));
    flush(() => fireEvent.click(within(remembered).getByRole("button", { name: "Remove rules" })));
    await waitFor(() => expect(onRemoveRules).toHaveBeenCalledWith(["r1", "r2"]));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("The rule was not removed."),
    );
    expect(within(remembered).getByText("Screen control")).toBeTruthy();
  });
});

describe("ApprovalsSection Advanced rules", () => {
  function advancedSummary(view: ReturnType<typeof renderSection>): HTMLElement {
    const summary = Array.from(
      view.container.querySelectorAll<HTMLElement>("summary.disclosure__trigger"),
    ).find((element) => /Advanced/.test(element.textContent ?? ""));
    if (!summary) throw new Error("no Advanced disclosure summary");
    return summary;
  }

  it("adds a deterministic shell rule for a Bot and tool", async () => {
    const onAddRule = vi.fn(async () => true);
    const view = renderSection({
      bots: [bot({ id: "b1", name: "Scout", owner: "u1" })],
      onAddRule,
    });
    const summary = advancedSummary(view);
    expect(summary.getAttribute("aria-expanded")).toBe("false");
    flush(() => fireEvent.click(summary));
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    const form = view.container.querySelector<HTMLFormElement>("form.approvals-rule-form");
    if (!form) throw new Error("no Advanced rule form");
    expect(form.querySelector<HTMLSelectElement>('select[name="rule_bot"]')?.value).toBe("b1");
    flush(() =>
      fireEvent.click(within(form).getByRole("button", { name: "Allow", pressed: false })),
    );
    flush(() =>
      fireEvent.change(form.querySelector('select[name="rule_tool"]') as HTMLSelectElement, {
        target: { value: "shell" },
      }),
    );
    const command = form.querySelector<HTMLInputElement>('input[name="rule_command"]');
    if (!command) throw new Error("no command prefix input");
    fireEvent.input(command, { target: { value: "  git  " } });
    flush();
    fireEvent.submit(form);
    await waitFor(() =>
      expect(onAddRule).toHaveBeenCalledWith({
        bot: "b1",
        effect: "allow",
        tool: "shell",
        command_prefix: "git",
        path_prefix: null,
      }),
    );
  });

  it("shows the scope one tool reads and keeps a refused rule for another try", async () => {
    const onAddRule = vi.fn(async () => false);
    const view = renderSection({
      bots: [bot({ id: "b1", name: "Scout", owner: "u1" })],
      onAddRule,
    });
    flush(() => fireEvent.click(advancedSummary(view)));
    const form = view.container.querySelector<HTMLFormElement>("form.approvals-rule-form");
    if (!form) throw new Error("no Advanced rule form");
    const tool = form.querySelector<HTMLSelectElement>('select[name="rule_tool"]');
    if (!tool) throw new Error("no tool select");
    flush(() => fireEvent.change(tool, { target: { value: "write_file" } }));
    expect(form.querySelector('input[name="rule_command"]')).toBeNull();
    const path = form.querySelector<HTMLInputElement>('input[name="rule_path"]');
    if (!path) throw new Error("no path prefix input");
    fireEvent.input(path, { target: { value: "/data" } });
    flush();
    fireEvent.submit(form);
    await waitFor(() =>
      expect(onAddRule).toHaveBeenCalledWith({
        bot: "b1",
        effect: "ask",
        tool: "write_file",
        command_prefix: null,
        path_prefix: "/data",
      }),
    );
    await waitFor(() =>
      expect(form.querySelector('[role="alert"]')?.textContent).toBe("The rule was not saved."),
    );
    expect(form.querySelector<HTMLInputElement>('input[name="rule_path"]')?.value).toBe("/data");
  });

  it("offers a Computer picker for a Bot with granted Computers and submits the chosen target", async () => {
    const onAddRule = vi.fn(async () => true);
    const view = renderSection({
      computers: [
        computer({ id: "h1", name: "Cloud", kind: "hosted", owner: "u1" }),
        computer({ id: "l1", name: "Desk Mac", kind: "local", owner: "u1" }),
        computer({ id: "s1", name: "Prod SSH", kind: "ssh", owner: "u1" }),
      ],
      bots: [
        bot({
          id: "b1",
          name: "Cloud Bot",
          owner: "u1",
          computer: "h1",
          granted_computers: ["l1", "s1"],
        }),
      ],
      onAddRule,
    });
    flush(() => fireEvent.click(advancedSummary(view)));
    const form = view.container.querySelector<HTMLFormElement>("form.approvals-rule-form");
    if (!form) throw new Error("no Advanced rule form");
    const target = form.querySelector<HTMLSelectElement>('select[name="rule_computer"]');
    if (!target) throw new Error("expected Computer selector for granted Computers");
    expect(target.value).toBe("l1");
    flush(() => fireEvent.change(target, { target: { value: "s1" } }));
    flush(() =>
      fireEvent.change(form.querySelector('select[name="rule_tool"]') as HTMLSelectElement, {
        target: { value: "shell" },
      }),
    );
    fireEvent.input(form.querySelector('input[name="rule_command"]') as HTMLInputElement, {
      target: { value: "systemctl" },
    });
    flush();
    fireEvent.submit(form);
    await waitFor(() =>
      expect(onAddRule).toHaveBeenCalledWith({
        bot: "b1",
        effect: "ask",
        tool: "shell",
        command_prefix: "systemctl",
        path_prefix: null,
        computer: "s1",
      }),
    );
  });

  it("renders the error banner and retries when loading saved rules fails", async () => {
    const onRefreshRules = vi.fn(async () => {});
    const view = renderSection({
      rulesStatus: "error",
      onRefreshRules,
    });
    expect(view.getByText("This could not be read.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(onRefreshRules).toHaveBeenCalledOnce());
  });
});

describe("ApprovalsSection Personal computers", () => {
  it("lists personal Local and SSH Computers with Run directly switches and quiet computer settings buttons", async () => {
    const laptop = computer({ id: "p2", name: "Laptop", execution_policy: "ask_first" });
    const buildBox = computer({
      id: "s1",
      kind: "ssh",
      name: "Build Box",
      execution_policy: "ask_every",
    });
    const onOpenComputer = vi.fn();
    const view = renderSection({
      account: member,
      computers: [
        computer({ id: "p1", name: "Workstation", execution_policy: "allow" }),
        laptop,
        buildBox,
        computer({ id: "h1", kind: "hosted", name: "Hosted Box" }),
        computer({ id: "p9", owner: "u2", name: "Other Box" }),
      ],
      onOpenComputer,
    });

    expect(view.getByRole("heading", { name: "Personal Computers" })).toBeTruthy();
    const workstationSwitch = view.getByRole("switch", {
      name: "Run directly on Workstation",
    }) as HTMLInputElement;
    expect(workstationSwitch.checked).toBe(true);
    const laptopSwitch = view.getByRole("switch", {
      name: "Run directly on Laptop",
    }) as HTMLInputElement;
    expect(laptopSwitch.checked).toBe(false);
    expect(laptopSwitch.closest(".row")?.textContent).toContain("Ask once");
    const sshSwitch = view.getByRole("switch", {
      name: "Run directly on Build Box",
    }) as HTMLInputElement;
    expect(sshSwitch.checked).toBe(false);
    expect(view.queryByRole("switch", { name: "Run directly on Hosted Box" })).toBeNull();
    expect(view.queryByRole("switch", { name: "Run directly on Other Box" })).toBeNull();

    const rowName = view.container.querySelector(".approvals-computer__name")?.textContent;
    expect(rowName).toContain("Workstation");
    expect(rowName).toContain("Online");
    const workstationRow = workstationSwitch.closest<HTMLElement>(".row");
    if (!workstationRow) throw new Error("no Workstation row");
    const settingsBtn = within(workstationRow).getByRole("button", { name: "Computer settings" });
    expect(settingsBtn.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-gear");
    flush(() => fireEvent.click(settingsBtn));
    expect(onOpenComputer).toHaveBeenCalledWith("p1");
  });

  it("keeps Local computer switches honest and interactive under Minimal prompts while noting personal chat behavior", async () => {
    const pcAskEvery = computer({ id: "p1", name: "Workstation", execution_policy: "ask_every" });
    const pcAskFirst = computer({ id: "p2", name: "Laptop", execution_policy: "ask_first" });
    const pcAllow = computer({ id: "p3", name: "Studio", execution_policy: "allow" });
    const ssh = computer({
      id: "s1",
      kind: "ssh",
      name: "Build Box",
      execution_policy: "ask_every",
    });
    const onSetExecutionPolicy = vi.fn(async () => true);
    const view = renderSection({
      approvalMode: "never_ask",
      computers: [pcAskEvery, pcAskFirst, pcAllow, ssh],
      onSetExecutionPolicy,
    });

    const localSwitch = view.getByRole("switch", {
      name: "Run directly on Workstation",
    }) as HTMLInputElement;
    expect(localSwitch.checked).toBe(false);
    expect(localSwitch.disabled).toBe(false);
    expect(localSwitch.closest(".row")?.textContent).toContain("Direct in personal chats");
    flush(() => fireEvent.click(localSwitch));
    await waitFor(() => expect(onSetExecutionPolicy).toHaveBeenCalledWith(pcAskEvery, "allow"));

    const askFirstSwitch = view.getByRole("switch", {
      name: "Run directly on Laptop",
    }) as HTMLInputElement;
    expect(askFirstSwitch.checked).toBe(false);
    expect(askFirstSwitch.disabled).toBe(false);
    expect(askFirstSwitch.closest(".row")?.textContent).toContain(
      "Ask once · Direct in personal chats",
    );

    const allowSwitch = view.getByRole("switch", {
      name: "Run directly on Studio",
    }) as HTMLInputElement;
    expect(allowSwitch.checked).toBe(true);
    expect(allowSwitch.disabled).toBe(false);
    expect(allowSwitch.closest(".row")?.textContent).not.toContain("Direct in personal chats");
    flush(() => fireEvent.click(allowSwitch));
    await waitFor(() => expect(onSetExecutionPolicy).toHaveBeenCalledWith(pcAllow, "ask_every"));

    const sshSwitch = view.getByRole("switch", {
      name: "Run directly on Build Box",
    }) as HTMLInputElement;
    expect(sshSwitch.checked).toBe(false);
    expect(sshSwitch.disabled).toBe(false);
    expect(sshSwitch.closest(".row")?.textContent).not.toContain("Direct in personal chats");
    flush(() => fireEvent.click(sshSwitch));
    await waitFor(() => expect(onSetExecutionPolicy).toHaveBeenCalledWith(ssh, "allow"));
  });

  it("applies a Run directly toggle optimistically and rolls it back when refused", async () => {
    const pc = computer({ id: "p1", name: "Workstation", execution_policy: "ask_first" });
    let settle!: (saved: boolean) => void;
    const onSetExecutionPolicy = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          settle = resolve;
        }),
    );
    const view = renderSection({
      computers: [pc],
      onSetExecutionPolicy,
    });
    const toggle = view.getByRole("switch", {
      name: "Run directly on Workstation",
    }) as HTMLInputElement;
    expect(toggle.checked).toBe(false);
    flush(() => fireEvent.click(toggle));
    expect(onSetExecutionPolicy).toHaveBeenCalledWith(pc, "allow");
    expect(toggle.checked).toBe(true);
    expect(toggle.disabled).toBe(true);
    settle(false);
    await waitFor(() => expect(toggle.checked).toBe(false));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("The execution policy was not saved."),
    );
    expect(toggle.disabled).toBe(false);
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
  });
});
