import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { type ComponentProps, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  ApprovalExceptionView,
  ApprovalMode,
  Bot,
  Computer,
  Model,
  Provider,
  ReviewModelSource,
  Rule,
  User,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { LEGACY_SCREEN_TOOLS } from "@/shared/lib/tools";
import { botUsageOf } from "@/test/builders";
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
    working_dir: "/Users/ada",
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
    paired: true,
    execution_policy: "ask_first",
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
    toolsOpen: false,
    onOpenTools: () => {},
    ...overrides,
  };
}

function renderSection(overrides: Partial<Props> = {}) {
  return render(() => <ApprovalsSection {...defaults(overrides)} />);
}

function boxWithTitle(view: ReturnType<typeof renderSection>, title: string): HTMLElement {
  const heading = view.getByText(title, { selector: ".approvals-box__title" });
  const box = heading.closest<HTMLElement>(".approvals-box");
  if (!box) throw new Error(`no "${title}" box`);
  return box;
}

function openDialog(): HTMLElement {
  return within(document.body).getByRole("alertdialog");
}

async function openMenu(view: ReturnType<typeof renderSection>, trigger: RegExp | string) {
  flush(() => fireEvent.click(view.getByRole("button", { name: trigger })));
  await waitFor(() =>
    expect(within(document.body).getAllByRole("menuitemradio").length).toBeGreaterThan(0),
  );
}

async function pick(
  view: ReturnType<typeof renderSection>,
  trigger: RegExp | string,
  option: string,
) {
  await openMenu(view, trigger);
  flush(() => fireEvent.click(within(document.body).getByRole("menuitemradio", { name: option })));
}

async function chooseMode(view: ReturnType<typeof renderSection>, label: string) {
  flush(() => fireEvent.click(view.getByRole("radio", { name: label })));
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
});

describe("ApprovalsSection mode and payment", () => {
  it("orders the three modes and writes the chosen one", async () => {
    const [mode, setMode] = createSignal<ApprovalMode>("standard");
    const onApprovalMode = vi.fn(async (next: ApprovalMode) => {
      setMode(next);
      return true;
    });
    const view = render(() => (
      <ApprovalsSection {...defaults({ approvalMode: mode(), onApprovalMode })} />
    ));
    expect(view.getByRole("heading", { name: "Approvals" })).toBeTruthy();
    expect(view.getByRole("heading", { name: "General" })).toBeTruthy();

    const options = view.getAllByRole("radio") as HTMLInputElement[];
    expect(options.map((option) => option.value)).toEqual(["standard", "auto", "never_ask"]);
    expect(
      ["Standard", "Auto review", "Minimal prompts"].map((name) =>
        view.getByRole("radio", { name }).getAttribute("value"),
      ),
    ).toEqual(["standard", "auto", "never_ask"]);
    expect(
      view.getByText(
        "Routine reads and sandbox work run directly; asks before sending, changing settings, or unapproved local actions.",
      ),
    ).toBeTruthy();
    expect(
      view.getByText(
        "A model checks actions against your request—allowing routine ones and asking you when unsure.",
      ),
    ).toBeTruthy();
    expect(
      view.getByText(
        "Skip routine prompts in your own chats and personal spaces; explicit rules and high-risk boundaries still ask.",
      ),
    ).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("radio", { name: "Auto review" })));
    await waitFor(() => expect(onApprovalMode).toHaveBeenCalledWith("auto"));
    await waitFor(() =>
      expect((view.getByRole("radio", { name: "Auto review" }) as HTMLInputElement).checked).toBe(
        true,
      ),
    );
    expect(
      view.getByText(
        "A model checks actions against your request—allowing routine ones and asking you when unsure.",
      ),
    ).toBeTruthy();
  });

  it("shows the single bottom note and the review model fallback hint in plain language", () => {
    flush(() => setLocale("zh-CN"));
    const view = renderSection({
      approvalMode: "auto",
      autoReviewAvailable: true,
      models: [model({ id: "m1", name: "GPT-5 mini", display_name: "GPT-5 mini" })],
      providers: [provider()],
      reviewModelEffective: { id: "m1", name: "GPT-5 mini", source: "space" },
    });
    expect(
      (view.getAllByRole("radio") as HTMLInputElement[]).map((option) => option.value),
    ).toEqual(["standard", "auto", "never_ask"]);
    expect(view.getByText("标准")).toBeTruthy();
    expect(view.getByText("自动审核")).toBeTruthy();
    expect(view.getByText("减少询问")).toBeTruthy();
    expect(
      view.getByText(
        "先由模型按你的要求把关：明确的常规操作自动放行，拿不准或风险较高的再交给你确认。",
      ),
    ).toBeTruthy();
    expect(view.getByText("当前：GPT-5 mini · 空间默认")).toBeTruthy();
    const fallbackHint = view.getByText("没有可用审核模型时，需要把关的操作会直接交给你确认。");
    expect(fallbackHint.className).toBe("approvals-model__hint");
    const note = view.getByText(
      "无论选择哪种方式，付款、填写密码、发送草稿、修改重要权限、多人共享以及你设为「先询问」的操作，仍会先经你确认。",
    );
    expect(note.className).toContain("approvals-group__note");
    expect(view.getAllByText(/无论选择哪种方式/)).toHaveLength(1);
    expect(view.container.textContent).not.toContain("自动审批");
  });

  it("keeps the confirmed mode and explains a refused write", async () => {
    const onApprovalMode = vi.fn(async () => false);
    const view = renderSection({ approvalMode: "standard", onApprovalMode });
    await chooseMode(view, "Minimal prompts");
    await waitFor(() => expect(onApprovalMode).toHaveBeenCalledWith("never_ask"));
    await waitFor(() => expect(view.getByText("The approval mode was not saved.")).toBeTruthy());
    expect((view.getByRole("radio", { name: "Standard" }) as HTMLInputElement).checked).toBe(true);
  });

  it("asks before enabling follow-payment and only then disables the built-in exception", async () => {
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
    expect(view.getByText("Asks before orders, payments, or transfers.")).toBeTruthy();
    await pick(view, /^Payment confirmation: /, "Follow approval mode");
    expect(onToggleException).not.toHaveBeenCalled();
    await waitFor(() => openDialog());
    expect(
      within(openDialog()).getByRole("heading", { name: "Stop confirming each payment?" }),
    ).toBeTruthy();
    expect(
      within(openDialog()).getByText(
        "Orders, payments, and transfers will follow the approval rules and may no longer ask you separately.",
      ),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        within(openDialog()).getByRole("button", {
          name: "Follow approval mode",
        }),
      ),
    );
    await waitFor(() => expect(onToggleException).toHaveBeenCalledWith("builtin:payments", false));
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Payment confirmation: Follow approval mode" }),
      ).toBeTruthy(),
    );
  });

  it("rolls payment back and reports a refused write", async () => {
    const onToggleException = vi.fn(async () => false);
    const view = renderSection({ onToggleException });
    await pick(view, /^Payment confirmation: /, "Follow approval mode");
    await waitFor(() => openDialog());
    flush(() =>
      fireEvent.click(
        within(openDialog()).getByRole("button", {
          name: "Follow approval mode",
        }),
      ),
    );
    await waitFor(() =>
      expect(view.getByText("The payment confirmation was not saved.")).toBeTruthy(),
    );
    expect(view.getByRole("button", { name: "Payment confirmation: Ask every time" })).toBeTruthy();
  });
});

describe("ApprovalsSection approval model", () => {
  it("shows the model only under Auto review", () => {
    const standard = renderSection({ approvalMode: "standard" });
    expect(standard.queryByText("Review model")).toBeNull();
    standard.unmount();

    const auto = renderSection({ approvalMode: "auto", autoReviewAvailable: true });
    expect(view_text(auto)).toContain("Review model");
  });

  it("lets an Admin change the model after naming the Space-wide effect", async () => {
    const onReviewModel = vi.fn(async () => true);
    const view = renderSection({
      approvalMode: "auto",
      autoReviewAvailable: true,
      models: [
        model({ id: "m1", name: "Atlas", display_name: "Atlas" }),
        model({ id: "m2", name: "Mini" }),
      ],
      providers: [provider()],
      reviewModelEffective: { id: "m1", name: "Atlas", source: "default" },
      onReviewModel,
    });
    expect(view.getByText("Current: Atlas · Default model")).toBeTruthy();
    await pick(view, /^Review model: /, "Mini");
    expect(onReviewModel).not.toHaveBeenCalled();
    await waitFor(() => openDialog());
    expect(
      within(openDialog()).getByRole("heading", { name: "Change the review model?" }),
    ).toBeTruthy();
    expect(
      within(openDialog()).getByText("Everyone in this Space will use Mini for Auto review."),
    ).toBeTruthy();
    flush(() => fireEvent.click(within(openDialog()).getByRole("button", { name: "Change" })));
    await waitFor(() => expect(onReviewModel).toHaveBeenCalledWith("m2"));
  });

  it("keeps a Member read-only and keeps the effective source visible", () => {
    const view = renderSection({
      account: member,
      approvalMode: "auto",
      autoReviewAvailable: true,
      reviewModelConfigured: "m1",
      reviewModelEffective: { id: "m1", name: "Atlas", source: "space" },
    });
    expect(view.queryByRole("button", { name: /^Review model: / })).toBeNull();
    expect(view_text(view)).toContain("Current: Atlas · Space default");
  });

  it.each<[ReviewModelSource, string]>([
    ["config", "Current: Atlas · Deployment config"],
    ["personal", "Current: Atlas · your personal model"],
    ["default", "Current: Atlas · Default model"],
  ])("names the %s source", (source, line) => {
    const view = renderSection({
      account: member,
      approvalMode: "auto",
      autoReviewAvailable: true,
      reviewModelEffective: { id: "m1", name: "Atlas", source },
    });
    expect(view_text(view)).toContain(line);
  });

  it("does not report a review-model warning outside Auto review", () => {
    const view = renderSection({
      approvalMode: "standard",
      autoReviewAvailable: false,
      reviewModelEffective: { id: "m1", name: "Atlas", source: "default" },
    });
    expect(view_text(view)).not.toContain("This review model cannot be called right now");
  });

  it("does not show the no-model warning outside Auto review", () => {
    const view = renderSection({
      approvalMode: "standard",
      autoReviewAvailable: false,
      reviewModelEffective: null,
    });
    expect(view_text(view)).not.toContain("No usable review model");
  });

  it("warns only under Auto review when the effective model cannot be called", () => {
    const view = renderSection({
      approvalMode: "auto",
      autoReviewAvailable: false,
      reviewModelEffective: { id: "m1", name: "Atlas", source: "default" },
    });
    expect(
      view.getByText(
        "This review model cannot be called right now: its Provider key or runtime is unavailable.",
      ),
    ).toBeTruthy();
  });
});

function view_text(view: ReturnType<typeof renderSection>): string {
  return view.container.textContent ?? "";
}

describe("ApprovalsSection exception rules", () => {
  it("adds an Ask rule inline with Enter", async () => {
    const onAddException = vi.fn(async () => true);
    const view = renderSection({ onAddException });
    const ask = boxWithTitle(view, "Ask first");
    flush(() =>
      fireEvent.click(within(ask).getByRole("button", { name: "Add exception: Ask first" })),
    );
    const input = ask.querySelector<HTMLTextAreaElement>('textarea[name="approval_exception_ask"]');
    if (!input) throw new Error("no Ask draft");
    expect(ask.textContent).toContain("Asks you first in every mode.");
    fireEvent.input(input, { target: { value: "  Email clients  " } });
    flush();
    flush(() => fireEvent.keyDown(input, { key: "Enter" }));
    await waitFor(() => expect(onAddException).toHaveBeenCalledWith("ask", "Email clients"));
  });

  it("counts characters as code points, refuses duplicates and keeps the draft", async () => {
    const onAddException = vi.fn(async () => false);
    const view = renderSection({
      approvalMode: "auto",
      approvalExceptions: [
        exception(),
        exception({ id: "e1", effect: "ask", text: "Delete photos", created_at: 1 }),
        exception({ id: "e2", effect: "allow", text: "Tidy downloads", created_at: 2 }),
      ],
      onAddException,
    });
    const ask = boxWithTitle(view, "Ask first");
    flush(() =>
      fireEvent.click(within(ask).getByRole("button", { name: "Add exception: Ask first" })),
    );
    const input = ask.querySelector<HTMLTextAreaElement>('textarea[name="approval_exception_ask"]');
    if (!input) throw new Error("no Ask draft");

    // 200 emoji are 200 characters even though they are 400 UTF-16 units.
    fireEvent.input(input, { target: { value: "😀".repeat(200) } });
    flush();
    expect((within(ask).getByRole("button", { name: "Add" }) as HTMLButtonElement).disabled).toBe(
      false,
    );
    fireEvent.input(input, { target: { value: "😀".repeat(201) } });
    flush();
    expect(ask.textContent).toContain("Keep it to 200 characters or fewer.");
    expect((within(ask).getByRole("button", { name: "Add" }) as HTMLButtonElement).disabled).toBe(
      true,
    );

    fireEvent.input(input, { target: { value: "Delete photos" } });
    flush();
    expect(ask.textContent).toContain("This exception already exists.");
    expect((within(ask).getByRole("button", { name: "Add" }) as HTMLButtonElement).disabled).toBe(
      true,
    );

    fireEvent.input(input, { target: { value: "Send invoices" } });
    flush();
    flush(() => fireEvent.click(within(ask).getByRole("button", { name: "Add" })));
    await waitFor(() => expect(onAddException).toHaveBeenCalledWith("ask", "Send invoices"));
    await waitFor(() => expect(view.getByText("The exception was not saved.")).toBeTruthy());
    expect(input.value).toBe("Send invoices");
  });

  it("refuses an Allow rule that duplicates an Ask rule", () => {
    const view = renderSection({
      approvalMode: "auto",
      approvalExceptions: [
        exception(),
        exception({ id: "e1", effect: "ask", text: "Delete photos", created_at: 1 }),
      ],
    });
    const allow = boxWithTitle(view, "Never ask");
    flush(() =>
      fireEvent.click(within(allow).getByRole("button", { name: "Add exception: Never ask" })),
    );
    const input = allow.querySelector<HTMLTextAreaElement>(
      'textarea[name="approval_exception_allow"]',
    );
    if (!input) throw new Error("no Allow draft");
    fireEvent.input(input, { target: { value: "Delete photos" } });
    flush();
    expect(allow.textContent).toContain("This exception is already under Ask first.");
    expect((within(allow).getByRole("button", { name: "Add" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
  });

  it("pauses Allow rules outside Auto review and keeps a typed draft", async () => {
    const [mode, setMode] = createSignal<ApprovalMode>("auto");
    const onApprovalMode = vi.fn(async (next: ApprovalMode) => {
      setMode(next);
      return true;
    });
    const view = render(() => (
      <ApprovalsSection
        {...defaults({
          approvalMode: mode(),
          onApprovalMode,
          approvalExceptions: [exception()],
        })}
      />
    ));
    const allow = boxWithTitle(view, "Never ask");
    flush(() =>
      fireEvent.click(within(allow).getByRole("button", { name: "Add exception: Never ask" })),
    );
    const input = allow.querySelector<HTMLTextAreaElement>(
      'textarea[name="approval_exception_allow"]',
    );
    if (!input) throw new Error("no Allow draft");
    fireEvent.input(input, { target: { value: "Tidy downloads" } });
    flush();

    await chooseMode(view, "Standard");
    await waitFor(() => expect(mode()).toBe("standard"));
    const paused = boxWithTitle(view, "Never ask");
    expect(paused.textContent).toContain("Paused");
    expect(paused.textContent).toContain("Takes effect after you switch back to Auto review.");
    expect(paused.textContent).toContain("Tidy downloads");
    expect(paused.textContent).toContain("Draft, not saved");

    await chooseMode(view, "Auto review");
    await waitFor(() => expect(mode()).toBe("auto"));
    const restored = boxWithTitle(view, "Never ask");
    const restoredInput = restored.querySelector<HTMLTextAreaElement>(
      'textarea[name="approval_exception_allow"]',
    );
    expect(restoredInput?.value).toBe("Tidy downloads");
  });

  it("keeps a draft when the other exception editor opens", () => {
    const view = renderSection({ approvalMode: "auto" });
    const allow = boxWithTitle(view, "Never ask");
    flush(() =>
      fireEvent.click(within(allow).getByRole("button", { name: "Add exception: Never ask" })),
    );
    const allowInput = allow.querySelector<HTMLTextAreaElement>(
      'textarea[name="approval_exception_allow"]',
    );
    if (!allowInput) throw new Error("no Allow draft");
    fireEvent.input(allowInput, { target: { value: "Tidy downloads" } });
    flush();

    const ask = boxWithTitle(view, "Ask first");
    flush(() =>
      fireEvent.click(within(ask).getByRole("button", { name: "Add exception: Ask first" })),
    );
    expect(boxWithTitle(view, "Never ask").textContent).toContain("Tidy downloads");
    expect(boxWithTitle(view, "Never ask").textContent).toContain("Draft, not saved");
    expect(
      boxWithTitle(view, "Never ask").querySelector('textarea[name="approval_exception_allow"]'),
    ).toBeNull();
  });

  it("removes an exception only after the inline confirmation", async () => {
    const onRemoveException = vi.fn(async () => true);
    const view = renderSection({
      approvalExceptions: [
        exception(),
        exception({ id: "e1", effect: "ask", text: "Delete photos", created_at: 1 }),
      ],
      onRemoveException,
    });
    const ask = boxWithTitle(view, "Ask first");
    const row = within(ask).getByText("Delete photos").closest<HTMLElement>(".approvals-rule-row");
    if (!row) throw new Error("no custom Ask row");
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Remove exception" })));
    expect(onRemoveException).not.toHaveBeenCalled();
    expect(row.textContent).toContain("may act without asking you first");
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(onRemoveException).toHaveBeenCalledWith("e1"));
  });

  it("clears drafts when the shell confirms a discard", () => {
    const [token, setToken] = createSignal(0);
    const view = render(() => <ApprovalsSection {...defaults({ discardToken: token() })} />);
    const ask = boxWithTitle(view, "Ask first");
    flush(() =>
      fireEvent.click(within(ask).getByRole("button", { name: "Add exception: Ask first" })),
    );
    const input = ask.querySelector<HTMLTextAreaElement>('textarea[name="approval_exception_ask"]');
    if (!input) throw new Error("no Ask draft");
    fireEvent.input(input, { target: { value: "Draft" } });
    flush();
    flush(() => setToken(1));
    expect(boxWithTitle(view, "Ask first").querySelector("textarea")).toBeNull();
  });
});

describe("ApprovalsSection tool permissions", () => {
  function toolsRender(overrides: Partial<Props> = {}) {
    return renderSection({ toolsOpen: true, ...overrides });
  }

  it("only treats the same author's rule bound to the same Computer as a duplicate", () => {
    const match = rule({ effect: "ask", tool: "read_file", command_prefix: null });
    const view = toolsRender({
      bots: [bot()],
      computers: [computer({ kind: "ssh" })],
      rules: [
        match,
        { ...match, rule: "r2", computer: "p1", user: "u2" },
        { ...match, rule: "r3", computer: "p1", path_prefix: "/photos", server: null },
      ],
    });
    const add = view.getByRole("button", { name: "Add rule" }) as HTMLButtonElement;
    expect(add.disabled).toBe(false);
    const input = view.getByRole("textbox", { name: "Path prefix" });
    flush(() => fireEvent.input(input, { target: { value: "/photos" } }));
    expect(view.getByText("This rule already exists.")).toBeTruthy();
    expect(add.disabled).toBe(true);
  });

  it("keeps a command prefix and a path prefix apart when switching back", async () => {
    const view = toolsRender({
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
    });
    await pick(view, /^Action: /, "Run commands");
    const command = view.getByRole("textbox", { name: "Command prefix" });
    fireEvent.input(command, { target: { value: "git status" } });
    flush();
    await pick(view, /^Action: /, "Read files");
    const path = view.getByRole("textbox", { name: "Path prefix" });
    fireEvent.input(path, { target: { value: "/photos/" } });
    flush();
    await pick(view, /^Action: /, "Run commands");
    expect((view.getByRole("textbox", { name: "Command prefix" }) as HTMLInputElement).value).toBe(
      "git status",
    );
    await pick(view, /^Action: /, "Read files");
    expect((view.getByRole("textbox", { name: "Path prefix" }) as HTMLInputElement).value).toBe(
      "/photos/",
    );
  });

  it("enters the tool page from the entry row and reports the rule count", () => {
    const onOpenTools = vi.fn();
    const view = renderSection({
      rules: [rule(), rule({ rule: "r2", tool: "read_file", command_prefix: null })],
      onOpenTools,
    });
    expect(view.getByText("2 rules set.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Manage rules" })));
    expect(onOpenTools).toHaveBeenCalledOnce();
  });

  it("counts the folded visible rules instead of the raw rule rows", () => {
    const screenFamily = (botId: string): Rule[] =>
      ["screenshot", ...LEGACY_SCREEN_TOOLS].map((tool, index) =>
        rule({
          rule: `${botId}-screen-${index}`,
          bot: botId,
          tool,
          screen: true,
          effect: "allow",
          command_prefix: null,
          path_prefix: null,
          computer: "p1",
        }),
      );
    const raw = [
      rule({
        rule: "ordinary",
        bot: "b1",
        tool: "read_file",
        effect: "allow",
        command_prefix: null,
        path_prefix: null,
        computer: "p1",
      }),
      ...screenFamily("b1"),
      ...screenFamily("b2"),
    ];
    expect(raw).toHaveLength(29);
    const bots = [bot({ id: "b1", name: "Scout" }), bot({ id: "b2", name: "Quill" })];
    const computers = [computer()];

    const entry = renderSection({ rules: raw, bots, computers });
    expect(entry.getByText("3 rules set.")).toBeTruthy();
    expect(entry.queryByText("29 rules set.")).toBeNull();
    entry.unmount();

    const tools = toolsRender({ rules: raw, bots, computers });
    expect(
      tools.getAllByRole("button", { name: "Remove the rules for Screen control" }),
    ).toHaveLength(2);
    expect(tools.getByRole("button", { name: "Remove the rule for Read file" })).toBeTruthy();
    tools.unmount();

    const empty = renderSection({ rules: [], bots, computers });
    expect(empty.getByText("Set approval rules for files and commands.")).toBeTruthy();
  });

  it("defaults to the first Bot with a Local or SSH Computer and collapses a Hosted-only form", async () => {
    const view = toolsRender({
      bots: [
        bot({ id: "b1", name: "Neha", computer: "h1" }),
        bot({ id: "b2", name: "Bob", computer: "p1" }),
      ],
      computers: [
        computer({ id: "h1", kind: "hosted", name: "Hosted" }),
        computer({ id: "p1", kind: "local", name: "pluto" }),
      ],
    });
    expect(view.getByRole("heading", { name: "Add file or command rule" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Bot: Bob" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Computer: pluto" })).toBeTruthy();
    expect((view.getByRole("button", { name: "Add rule" }) as HTMLButtonElement).disabled).toBe(
      false,
    );

    await pick(view, /^Bot: /, "Neha");
    expect(view.getByRole("button", { name: "Bot: Neha" })).toBeTruthy();
    expect(view.getByText("This Bot has no paired Local or SSH Computer.")).toBeTruthy();
    expect(view.queryByRole("button", { name: "Add rule" })).toBeNull();
    expect(view.queryByRole("textbox", { name: "Path prefix" })).toBeNull();
    expect(view.queryByRole("button", { name: /^Computer:/ })).toBeNull();
    expect(view.queryByRole("button", { name: /^Action:/ })).toBeNull();
    expect(view.queryByRole("button", { name: /^Handling:/ })).toBeNull();
  });

  it("lists saved rules with their effect, action, prefix, Bot, Computer and author", () => {
    const view = toolsRender({
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
      rules: [
        rule({
          rule: "r1",
          bot: "b1",
          user: "u2",
          effect: "allow",
          tool: "shell",
          command_prefix: "git status",
        }),
      ],
    });
    const saved = view.getByRole("heading", { name: "Saved rules" }).closest(".approvals-group");
    if (!saved) throw new Error("no Saved rules group");
    expect(saved.textContent).toContain("Allow · Run commands");
    expect(saved.textContent).toContain("git status");
    expect(saved.textContent).toContain("Scout · Workstation");
    expect(saved.textContent).toContain("Made by Grace");
    expect(saved.querySelector("code")?.textContent).toBe("git status");
  });

  it("creates a deterministic rule bound to the selected Computer", async () => {
    const onAddRule = vi.fn(async () => true);
    const view = toolsRender({
      bots: [
        bot({
          id: "b1",
          name: "Scout",
          computer: "p1",
          granted_computers: ["s1"],
        }),
      ],
      computers: [
        computer({ id: "p1", name: "Workstation" }),
        computer({ id: "s1", kind: "ssh", name: "Build Box" }),
      ],
      onAddRule,
    });
    expect(view.getByRole("heading", { name: "Add file or command rule" })).toBeTruthy();
    await pick(view, /^Computer: /, "Build Box");
    await pick(view, /^Action: /, "Run commands");
    const prefix = view.getByRole("textbox", { name: "Command prefix" });
    fireEvent.input(prefix, { target: { value: "  git status  " } });
    flush();
    expect(view.getByText("Only commands starting with “git status”.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add rule" })));
    await waitFor(() =>
      expect(onAddRule).toHaveBeenCalledWith({
        bot: "b1",
        effect: "ask",
        tool: "shell",
        command_prefix: "git status",
        path_prefix: null,
        computer: "s1",
      }),
    );
  });

  it("asks once more before writing an unprefixed Allow for every match", async () => {
    const onAddRule = vi.fn(async () => true);
    const view = toolsRender({
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
      onAddRule,
    });
    await pick(view, /^Handling: /, "Allow");
    expect(view.getByText("Applies to every path.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add rule" })));
    expect(onAddRule).not.toHaveBeenCalled();
    await waitFor(() => openDialog());
    const dialog = openDialog();
    expect(within(dialog).getByRole("heading", { name: "Allow reading every file?" })).toBeTruthy();
    expect(
      within(dialog).getByText(
        "Without a path prefix, this rule covers every matching action for Scout on “Workstation”.",
      ),
    ).toBeTruthy();
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Add rule" })));
    await waitFor(() =>
      expect(onAddRule).toHaveBeenCalledWith({
        bot: "b1",
        effect: "allow",
        tool: "read_file",
        command_prefix: null,
        path_prefix: null,
        computer: "p1",
      }),
    );
  });

  it("does not silently retarget a draft whose Bot disappears", async () => {
    const [bots, setBots] = createSignal([
      bot({ id: "b1", name: "Scout", computer: "p1" }),
      bot({ id: "b2", name: "Quill", computer: "p1" }),
    ]);
    const onAddRule = vi.fn(async () => true);
    const view = render(() => (
      <ApprovalsSection
        {...defaults({
          toolsOpen: true,
          bots: bots(),
          computers: [computer({ id: "p1", name: "Workstation" })],
          onAddRule,
        })}
      />
    ));
    await pick(view, /^Bot: /, "Quill");
    await waitFor(() => expect(view.getByRole("button", { name: "Bot: Quill" })).toBeTruthy());
    flush(() => setBots([bot({ id: "b1", name: "Scout", computer: "p1" })]));
    await waitFor(() =>
      expect(view.getByText("This Bot is no longer available. Choose another.")).toBeTruthy(),
    );
    expect((view.getByRole("button", { name: "Add rule" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
    expect(onAddRule).not.toHaveBeenCalled();
  });

  it("keeps an unpaired Home Computer's saved rule visible and removable", async () => {
    const onRemoveRules = vi.fn(async () => true);
    const view = toolsRender({
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation", paired: false })],
      rules: [rule({ rule: "r1", tool: "read_file", command_prefix: null, path_prefix: null })],
      onRemoveRules,
    });
    expect(view.getByRole("heading", { name: "Saved rules" })).toBeTruthy();
    expect(view.getByText("Target Computer not paired · not in effect")).toBeTruthy();
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Remove the rule for Read file" })),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove rule" })));
    await waitFor(() => expect(onRemoveRules).toHaveBeenCalledWith(["r1"]));
  });

  it("removes a saved rule after confirmation and reports a refusal", async () => {
    const onRemoveRules = vi.fn(async () => false);
    const view = toolsRender({
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
      rules: [rule({ rule: "r1", tool: "shell", command_prefix: "git" })],
      onRemoveRules,
    });
    const remove = view.getByRole("button", {
      name: "Remove the rule for Shell command · git",
    });
    flush(() => fireEvent.click(remove));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove rule" })));
    await waitFor(() => expect(onRemoveRules).toHaveBeenCalledWith(["r1"]));
    await waitFor(() => expect(view.getByText("The rule was not removed.")).toBeTruthy());
  });

  it("shows a load error with retry", async () => {
    const onRefreshRules = vi.fn(async () => {});
    const view = toolsRender({ rulesStatus: "error", onRefreshRules });
    expect(view.getByText("This could not be read.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(onRefreshRules).toHaveBeenCalledOnce());
  });
});

describe("ApprovalsSection computers", () => {
  it("offers three Local policies and two SSH policies", async () => {
    const view = renderSection({
      computers: [
        computer({ id: "p1", name: "Workstation", execution_policy: "ask_first" }),
        computer({ id: "s1", kind: "ssh", name: "Build Box", execution_policy: "ask_every" }),
      ],
    });
    expect(view.getByRole("button", { name: "Execution for Workstation: Ask once" })).toBeTruthy();
    expect(
      view.getByRole("button", { name: "Execution for Build Box: Ask every time" }),
    ).toBeTruthy();
    await openMenu(view, /^Execution for Workstation: /);
    expect(
      within(document.body)
        .getAllByRole("menuitemradio")
        .map((item) => item.textContent?.trim()),
    ).toEqual(["Ask every time", "Ask once", "Run directly"]);
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: /^Execution for Workstation: / })),
    );
    await waitFor(() =>
      expect(within(document.body).queryAllByRole("menuitemradio")).toHaveLength(0),
    );

    await openMenu(view, /^Execution for Build Box: /);
    expect(
      within(document.body)
        .getAllByRole("menuitemradio")
        .map((item) => item.textContent?.trim()),
    ).toEqual(["Ask every time", "Run directly"]);
  });

  it("writes a policy and rolls it back when refused", async () => {
    const workstation = computer({ id: "p1", name: "Workstation", execution_policy: "ask_first" });
    const onSetExecutionPolicy = vi.fn(async () => false);
    const view = renderSection({
      computers: [workstation],
      onSetExecutionPolicy,
    });
    await pick(view, /^Execution for Workstation: /, "Run directly");
    await waitFor(() => expect(onSetExecutionPolicy).toHaveBeenCalledWith(workstation, "allow"));
    await waitFor(() => expect(view.getByText("The execution policy was not saved.")).toBeTruthy());
    expect(view.getByRole("button", { name: "Execution for Workstation: Ask once" })).toBeTruthy();
  });

  it("hides unpaired Local Computers and keeps offline paired ones", () => {
    const view = renderSection({
      computers: [
        computer({ id: "p1", name: "Unpaired", paired: false }),
        computer({ id: "p2", name: "Offline", paired: true, online: false }),
      ],
    });
    expect(view.queryByText("Unpaired")).toBeNull();
    expect(view.getByText("Offline")).toBeTruthy();
  });

  it("explains Minimal prompts only while a Local Computer still asks", () => {
    const asking = renderSection({
      approvalMode: "never_ask",
      computers: [computer({ id: "p1", execution_policy: "ask_first" })],
    });
    expect(
      asking.getByText(
        "With Minimal prompts, routine actions in your Chats skip this computer's confirmation.",
      ),
    ).toBeTruthy();
    asking.unmount();

    const direct = renderSection({
      approvalMode: "never_ask",
      computers: [computer({ id: "p1", execution_policy: "allow" })],
    });
    expect(
      direct.queryByText(
        "With Minimal prompts, routine actions in your Chats skip this computer's confirmation.",
      ),
    ).toBeNull();
  });

  it("opens the real Computer detail from both the name and the settings control", () => {
    const onOpenComputer = vi.fn();
    const view = renderSection({
      computers: [computer({ id: "p1", name: "Workstation" })],
      onOpenComputer,
    });
    flush(() => fireEvent.click(view.getByRole("button", { name: /^Workstation/ })));
    expect(onOpenComputer).toHaveBeenLastCalledWith("p1");
    flush(() =>
      fireEvent.click(view.getByRole("button", { name: "Computer settings: Workstation" })),
    );
    expect(onOpenComputer).toHaveBeenLastCalledWith("p1");
  });
});

describe("ApprovalsSection shell contract", () => {
  it("reports drafts, layers, and waiting writes", async () => {
    const onDraftChange = vi.fn();
    const onLayerChange = vi.fn();
    let settle: ((saved: boolean) => void) | undefined;
    const view = renderSection({
      onDraftChange,
      onLayerChange,
      onAddException: () =>
        new Promise<boolean>((resolve) => {
          settle = resolve;
        }),
    });
    expect(onDraftChange).toHaveBeenCalledWith({ dirty: false, saving: false });

    await openMenu(view, /^Payment confirmation: /);
    await waitFor(() => expect(onLayerChange).toHaveBeenLastCalledWith(true));
    flush(() => fireEvent.click(view.getByRole("button", { name: /^Payment confirmation: / })));
    await waitFor(() => expect(onLayerChange).toHaveBeenLastCalledWith(false));

    const ask = boxWithTitle(view, "Ask first");
    flush(() =>
      fireEvent.click(within(ask).getByRole("button", { name: "Add exception: Ask first" })),
    );
    const input = ask.querySelector<HTMLTextAreaElement>('textarea[name="approval_exception_ask"]');
    if (!input) throw new Error("no Ask draft");
    fireEvent.input(input, { target: { value: "Draft" } });
    flush();
    await waitFor(() =>
      expect(onDraftChange).toHaveBeenLastCalledWith({ dirty: true, saving: false }),
    );
    flush(() => fireEvent.keyDown(input, { key: "Enter" }));
    await waitFor(() =>
      expect(onDraftChange).toHaveBeenLastCalledWith({ dirty: true, saving: true }),
    );
    settle?.(true);
    await waitFor(() =>
      expect(onDraftChange).toHaveBeenLastCalledWith({ dirty: false, saving: false }),
    );
    expect(onLayerChange).toHaveBeenCalled();
  });
});
