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
import { type MessageKey, setLocale, t } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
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
    onOpenComputers: () => {},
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

function openRuleForm(view: ReturnType<typeof renderSection>) {
  flush(() => fireEvent.click(view.getByRole("button", { name: "Add file or command rule" })));
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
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
    expect(view.getByRole("heading", { name: "Approval mode" })).toBeTruthy();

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
        "Skip routine prompts in your own chats, personal boards, and clean schedules. High-risk actions and explicit rules still ask.",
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
    expect(view.getByText("当前：GPT-5 mini · 当前默认")).toBeTruthy();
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
    expect(within(openDialog()).getByText("Everyone will use Mini for Auto review.")).toBeTruthy();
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
    expect(view_text(view)).toContain("Current: Atlas · Current default");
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
    openRuleForm(view);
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
    openRuleForm(view);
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
    expect(view.getByText("2 permissions and rules saved.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "View and manage" })));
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
    expect(entry.getByText("3 permissions and rules saved.")).toBeTruthy();
    expect(entry.queryByText("29 permissions and rules saved.")).toBeNull();
    entry.unmount();

    const tools = toolsRender({ rules: raw, bots, computers });
    expect(
      tools.getAllByRole("button", {
        name: /Remove permission for (Scout|Quill): Allow · Screen control · Workstation · Local computer/,
      }),
    ).toHaveLength(2);
    expect(
      tools.getByRole("button", {
        name: "Remove permission for Scout: Allow · Read files · Workstation",
      }),
    ).toBeTruthy();
    tools.unmount();

    const empty = renderSection({ rules: [], bots, computers });
    expect(
      empty.getByText(
        "Actions you chose “Always allow” for and file or command rules you set for each computer appear here.",
      ),
    ).toBeTruthy();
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
    expect(view.getByRole("button", { name: "Add file or command rule" })).toBeTruthy();
    openRuleForm(view);
    expect(view.getByRole("button", { name: "Bot: Bob" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Computer: pluto" })).toBeTruthy();
    expect((view.getByRole("button", { name: "Add rule" }) as HTMLButtonElement).disabled).toBe(
      false,
    );

    await pick(view, /^Bot: /, "Neha");
    expect(view.getByRole("button", { name: "Bot: Neha" })).toBeTruthy();
    expect(
      view.getByText(
        "This Bot only uses a hosted computer, so it doesn’t need file or command rules. Choose another Bot or grant it access to a local or SSH computer in computer settings.",
      ),
    ).toBeTruthy();
    expect(view.getByRole("button", { name: "Go to computer settings" })).toBeTruthy();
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
    expect(view.container.textContent).toContain("Allow · Run commands");
    expect(view.container.textContent).toContain("Scout · Workstation");
    expect(view.container.textContent).toContain("Made by Grace");
    expect(view.getByText("git status").tagName).toBe("CODE");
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
    expect(view.getByRole("button", { name: "Add file or command rule" })).toBeTruthy();
    openRuleForm(view);
    await pick(view, /^Computer: /, "Build Box");
    await pick(view, /^Action: /, "Run commands");
    const prefix = view.getByRole("textbox", { name: "Command prefix" });
    fireEvent.input(prefix, { target: { value: "  git status  " } });
    flush();
    expect(
      view.getByText("Ask me before Scout runs a command starting with “git status” on Build Box."),
    ).toBeTruthy();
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
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Add file or command rule" })).toBeTruthy(),
    );
  });

  it("asks once more before writing an unprefixed Allow for every match", async () => {
    const onAddRule = vi.fn(async () => true);
    const view = toolsRender({
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
      onAddRule,
    });
    openRuleForm(view);
    await pick(view, /^Handling: /, "Allow");
    expect(view.getByText("Allow Scout to read any file on Workstation.")).toBeTruthy();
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
    openRuleForm(view);
    await pick(view, /^Bot: /, "Quill");
    await waitFor(() => expect(view.getByRole("button", { name: "Bot: Quill" })).toBeTruthy());
    flush(() => setBots([bot({ id: "b1", name: "Scout", computer: "p1" })]));
    await waitFor(() =>
      expect(view.getByText("This Bot is no longer available. Choose another.")).toBeTruthy(),
    );
    expect(
      view.queryByText("This Computer is no longer available for this Bot. Choose another."),
    ).toBeNull();
    expect(view.queryByRole("button", { name: /^Computer:/ })).toBeNull();
    expect(view.queryByText("Computer")).toBeNull();
    expect(view.queryByRole("button", { name: "Add rule" })).toBeNull();
    expect(onAddRule).not.toHaveBeenCalled();
  });

  it("hides the Computer row when a Hosted-only Bot disappears and recovers on choosing another Bot", async () => {
    const [bots, setBots] = createSignal([
      bot({ id: "b1", name: "Scout", computer: "p1" }),
      bot({ id: "b2", name: "Neha", computer: "h1" }),
    ]);
    const view = render(() => (
      <ApprovalsSection
        {...defaults({
          toolsOpen: true,
          bots: bots(),
          computers: [
            computer({ id: "p1", name: "Workstation" }),
            computer({ id: "h1", kind: "hosted", name: "Hosted" }),
          ],
        })}
      />
    ));
    openRuleForm(view);
    await pick(view, /^Bot: /, "Neha");
    await waitFor(() => expect(view.getByRole("button", { name: "Bot: Neha" })).toBeTruthy());
    flush(() => setBots([bot({ id: "b1", name: "Scout", computer: "p1" })]));
    await waitFor(() =>
      expect(view.getByText("This Bot is no longer available. Choose another.")).toBeTruthy(),
    );
    expect(view.queryByText("Computer")).toBeNull();
    expect(
      view.queryByText("This Computer is no longer available for this Bot. Choose another."),
    ).toBeNull();
    expect(view.queryByRole("button", { name: "Add rule" })).toBeNull();

    await pick(view, /^Bot: /, "Scout");
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Computer: Workstation" })).toBeTruthy(),
    );
    expect((view.getByRole("button", { name: "Add rule" }) as HTMLButtonElement).disabled).toBe(
      false,
    );
  });

  it("clears reported dirty state when the rule form becomes unavailable without losing the draft", async () => {
    const [computers, setComputers] = createSignal([computer({ id: "p1", name: "Workstation" })]);
    const onDraftChange = vi.fn();
    const view = render(() => (
      <ApprovalsSection
        {...defaults({
          toolsOpen: true,
          bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
          computers: computers(),
          onDraftChange,
        })}
      />
    ));
    openRuleForm(view);
    const input = view.getByRole("textbox", { name: "Path prefix" });
    flush(() => fireEvent.input(input, { target: { value: "/photos/" } }));
    await waitFor(() =>
      expect(onDraftChange).toHaveBeenLastCalledWith({
        dirty: true,
        saving: false,
        ruleDirty: true,
      }),
    );

    flush(() => setComputers([computer({ id: "h1", kind: "hosted", name: "Hosted" })]));
    await waitFor(() =>
      expect(onDraftChange).toHaveBeenLastCalledWith({ dirty: false, saving: false }),
    );
    expect(view.queryByRole("textbox", { name: "Path prefix" })).toBeNull();

    flush(() => setComputers([computer({ id: "p1", name: "Workstation" })]));
    await waitFor(() =>
      expect((view.getByRole("textbox", { name: "Path prefix" }) as HTMLInputElement).value).toBe(
        "/photos/",
      ),
    );
    await waitFor(() =>
      expect(onDraftChange).toHaveBeenLastCalledWith({
        dirty: true,
        saving: false,
        ruleDirty: true,
      }),
    );
  });

  it("keeps an unpaired Home Computer's saved rule visible and removable", async () => {
    const onRemoveRules = vi.fn(async () => true);
    const view = toolsRender({
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation", paired: false })],
      rules: [rule({ rule: "r1", tool: "read_file", command_prefix: null, path_prefix: null })],
      onRemoveRules,
    });
    expect(view.container.textContent).toContain("Allow · Read files");
    expect(
      view.getByText("This computer is no longer paired, so this rule doesn’t apply right now"),
    ).toBeTruthy();
    flush(() =>
      fireEvent.click(
        view.getByRole("button", {
          name: "Remove permission for Scout: Allow · Read files · Workstation",
        }),
      ),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(onRemoveRules).toHaveBeenCalledWith(["r1"]));
  });

  it("removes a saved rule after confirmation, reports a refusal, and keeps focus on the failed row", async () => {
    const onRemoveRules = vi.fn(async () => false);
    const view = toolsRender({
      bots: [bot({ id: "b1", name: "Scout", computer: "p1" })],
      computers: [computer({ id: "p1", name: "Workstation" })],
      rules: [
        rule({ rule: "r1", effect: "ask", tool: "shell", command_prefix: "git" }),
        rule({ rule: "r2", effect: "allow", tool: "read_file", command_prefix: null }),
      ],
      onRemoveRules,
    });
    const firstLabel = "Remove permission for Scout: Ask first · Run commands git · Workstation";
    const remove = view.getByRole("button", { name: firstLabel });
    flush(() => fireEvent.click(remove));
    expect(
      view.getByText("After removing, Scout may do this without asking you first."),
    ).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(onRemoveRules).toHaveBeenCalledWith(["r1"]));
    await waitFor(() => expect(view.getByText("The rule was not removed.")).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: firstLabel })),
    );
  });

  it("shows a load error with retry", async () => {
    const onRefreshRules = vi.fn(async () => {});
    const view = toolsRender({ rulesStatus: "error", onRefreshRules });
    expect(view.getByText("This could not be read.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(onRefreshRules).toHaveBeenCalledOnce());
  });

  it("keeps entry, list, and post-removal counts in step", async () => {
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
    const [rules, setRules] = createSignal(raw);
    const [toolsOpen, setToolsOpen] = createSignal(false);
    const onRemoveRules = vi.fn(async (ids: string[]) => {
      setRules((current) => current.filter((entry) => !ids.includes(entry.rule)));
      return true;
    });
    const view = render(() => (
      <ApprovalsSection
        {...defaults({
          rules: rules(),
          bots,
          computers,
          toolsOpen: toolsOpen(),
          onOpenTools: () => setToolsOpen(true),
          onRemoveRules,
        })}
      />
    ));
    expect(view.getByText("3 permissions and rules saved.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "View and manage" })));
    expect(toolsOpen()).toBe(true);

    const headings = view
      .getAllByRole("heading", { level: 2 })
      .map((heading) => heading.textContent)
      .filter((text) => text !== "Approvals");
    expect(headings).toEqual(["Quill", "Scout"]);

    const removeScout = view.getByRole("button", {
      name: "Remove permission for Scout: Allow · Screen control · Workstation · Local computer",
    });
    flush(() => fireEvent.click(removeScout));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(onRemoveRules).toHaveBeenCalledOnce());
    expect(onRemoveRules.mock.calls[0]?.[0]).toHaveLength(14);
    await waitFor(() =>
      expect(view.getAllByRole("button", { name: /^Remove permission for / })).toHaveLength(2),
    );
    flush(() => setToolsOpen(false));
    expect(view.getByText("2 permissions and rules saved.")).toBeTruthy();
  });

  it("groups multiple Bots by display name and shows each rule's Computer scope", () => {
    const bots = [
      bot({ id: "b2", name: "Neha", computer: "h1" }),
      bot({ id: "b3", name: "Neha Dev", computer: "p1" }),
      bot({ id: "b1", name: "Karl", computer: "h1" }),
    ];
    const computers = [
      computer({ id: "h1", kind: "hosted", name: "Hosted" }),
      computer({ id: "p1", kind: "local", name: "pluto" }),
      computer({ id: "p2", kind: "local", name: "luna", paired: false }),
      computer({ id: "s1", kind: "ssh", name: "orion" }),
    ];
    const rules = [
      rule({ rule: "k", bot: "b1", tool: "screenshot", screen: true, computer: "h1" }),
      rule({ rule: "n", bot: "b2", tool: "space_create_bot", effect: "allow" }),
      rule({ rule: "s", bot: "b2", tool: "screenshot", screen: true, computer: "h1" }),
      rule({ rule: "a", bot: "b3", tool: "app_click", app_computer: "p1" }),
      rule({
        rule: "sh",
        bot: "b3",
        tool: "shell",
        command_prefix: "git status",
        computer: "p1",
      }),
      rule({ rule: "un", bot: "b3", tool: "read_file", computer: "p2" }),
      rule({ rule: "rv", bot: "b3", tool: "app_click", app_computer: "s1" }),
    ];
    const view = toolsRender({ bots, computers, rules });
    const headings = view
      .getAllByRole("heading", { level: 2 })
      .map((heading) => heading.textContent)
      .filter((text) => text !== "Approvals");
    expect(headings).toEqual(["Karl", "Neha", "Neha Dev"]);
    expect(view.getAllByText("Hosted computer")).toHaveLength(2);
    expect(view.getByText("pluto · Local computer")).toBeTruthy();
    expect(view.getByText("pluto")).toBeTruthy();
    expect(view.getByText("luna")).toBeTruthy();
    expect(view.getByText("orion · SSH computer")).toBeTruthy();
    expect(
      view.getByText("This computer is no longer paired, so this rule doesn’t apply right now"),
    ).toBeTruthy();
    expect(
      view.getByText("Access to this computer was revoked, so this rule doesn’t apply right now"),
    ).toBeTruthy();
    expect(view.container.textContent).toContain("Allow · Create Bot");
    view.unmount();

    const flat = toolsRender({
      bots: [bot({ id: "b3", name: "Neha Dev", computer: "p1" })],
      computers: [computer({ id: "p1", kind: "local", name: "pluto" })],
      rules: [
        rule({ rule: "a", bot: "b3", tool: "app_click", app_computer: "p1" }),
        rule({ rule: "sh", bot: "b3", tool: "shell", command_prefix: "git", computer: "p1" }),
        rule({ rule: "n", bot: "b3", tool: "space_create_bot", effect: "allow" }),
      ],
    });
    expect(flat.queryByRole("heading", { name: "Neha Dev" })).toBeNull();
    expect(flat.getByText("Neha Dev · pluto · Local computer")).toBeTruthy();
    expect(flat.getByText("Neha Dev · pluto")).toBeTruthy();
    expect(flat.getByText("Neha Dev")).toBeTruthy();
  });

  it("confirms inline removal with the Bot's consequence and moves focus across rows", async () => {
    const initial = [
      rule({
        rule: "s1",
        tool: "screenshot",
        screen: true,
        effect: "allow",
        computer: "p1",
      }),
      rule({
        rule: "r1",
        tool: "read_file",
        effect: "allow",
        computer: "p1",
        command_prefix: null,
        path_prefix: null,
      }),
    ];
    const [rules, setRules] = createSignal(initial);
    const onRemoveRules = vi.fn(async (ids: string[]) => {
      setRules((current) => current.filter((entry) => !ids.includes(entry.rule)));
      return true;
    });
    const view = render(() => (
      <ApprovalsSection
        {...defaults({
          toolsOpen: true,
          rules: rules(),
          bots: [bot()],
          computers: [computer()],
          onRemoveRules,
        })}
      />
    ));
    const first = view.getByRole("button", {
      name: "Remove permission for Scout: Allow · Screen control · Workstation · Local computer",
    });
    flush(() => fireEvent.click(first));
    expect(
      view.getByText("After removing, Scout will ask you again next time it tries this."),
    ).toBeTruthy();
    const cancel = view.getByRole("button", { name: "Cancel" });
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    flush(() => closeShortcutLayer());
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", {
          name: "Remove permission for Scout: Allow · Screen control · Workstation · Local computer",
        }),
      ),
    );

    flush(() =>
      fireEvent.click(
        view.getByRole("button", {
          name: "Remove permission for Scout: Allow · Screen control · Workstation · Local computer",
        }),
      ),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(onRemoveRules).toHaveBeenCalledWith(["s1"]));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", {
          name: "Remove permission for Scout: Allow · Read files · Workstation",
        }),
      ),
    );

    flush(() =>
      fireEvent.click(
        view.getByRole("button", {
          name: "Remove permission for Scout: Allow · Read files · Workstation",
        }),
      ),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(onRemoveRules).toHaveBeenLastCalledWith(["r1"]));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.getByRole("button", { name: "Add file or command rule" }),
      ),
    );
  });

  it("falls back to the page Back control when the last rule leaves with no add entry", async () => {
    const [rules, setRules] = createSignal([
      rule({
        rule: "r1",
        tool: "read_file",
        effect: "allow",
        computer: "p1",
        command_prefix: null,
        path_prefix: null,
      }),
    ]);
    const onRemoveRules = vi.fn(async (ids: string[]) => {
      setRules((current) => current.filter((entry) => !ids.includes(entry.rule)));
      return true;
    });
    const view = render(() => (
      <div>
        <button type="button" class="settings__back" aria-label="Back">
          Back
        </button>
        <ApprovalsSection
          {...defaults({
            toolsOpen: true,
            rules: rules(),
            bots: [bot()],
            computers: [],
            onRemoveRules,
          })}
        />
      </div>
    ));
    const remove = view.getByRole("button", {
      name: "Remove permission for Scout: Allow · Read files",
    });
    flush(() => fireEvent.click(remove));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    const back = view.getByRole("button", { name: "Back" });
    await waitFor(() => expect(document.activeElement).toBe(back));
  });

  it("collapses the form by default, focuses Bot first, and returns focus on collapse", async () => {
    const onOpenComputers = vi.fn();
    const view = toolsRender({
      bots: [bot({ id: "b1", name: "Neha", computer: "h1" }), bot({ id: "b2", name: "Bob" })],
      computers: [computer({ id: "h1", kind: "hosted", name: "Hosted" }), computer()],
      onOpenComputers,
    });
    const toggle = view.getByRole("button", { name: "Add file or command rule" });
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(view.queryByRole("button", { name: /^Bot: / })).toBeNull();
    flush(() => fireEvent.click(toggle));
    const botChoice = view.getByRole("button", { name: "Bot: Bob" });
    expect(view.getByRole("button", { name: "Computer: Workstation" })).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(botChoice));

    await pick(view, /^Bot: /, "Neha");
    expect(
      view.getByText(
        "This Bot only uses a hosted computer, so it doesn’t need file or command rules. Choose another Bot or grant it access to a local or SSH computer in computer settings.",
      ),
    ).toBeTruthy();
    expect(view.queryByRole("button", { name: /^Computer: / })).toBeNull();
    expect(view.queryByRole("button", { name: "Add rule" })).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Go to computer settings" })));
    expect(onOpenComputers).toHaveBeenCalledOnce();

    await pick(view, /^Bot: /, "Bob");
    const collapse = view.getByRole("button", {
      name: "Add file or command rule · Collapse the form",
    });
    expect(collapse.getAttribute("aria-expanded")).toBe("true");
    flush(() => fireEvent.click(collapse));
    flush(() => fireEvent.click(within(document.body).getByRole("button", { name: "Discard" })));
    const collapsed = view.getByRole("button", { name: "Add file or command rule" });
    await waitFor(() => expect(document.activeElement).toBe(collapsed));
    expect(collapsed.getAttribute("aria-expanded")).toBe("false");
  });

  it("asks before discarding a typed rule when collapsing, and resets only on discard", async () => {
    const view = toolsRender({
      bots: [bot()],
      computers: [computer()],
    });
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add file or command rule" })));
    const input = view.getByRole("textbox", { name: "Path prefix" }) as HTMLInputElement;
    flush(() => fireEvent.input(input, { target: { value: "/photos/" } }));
    const collapse = () =>
      view.getByRole("button", { name: "Add file or command rule · Collapse the form" });
    flush(() => fireEvent.click(collapse()));
    expect(within(document.body).getByText("Discard this rule?")).toBeTruthy();
    const keepEditing = within(document.body).getAllByRole("button", { name: "Keep editing" })[0];
    if (!keepEditing) throw new Error("no Keep editing button");
    flush(() => fireEvent.click(keepEditing));
    expect(within(document.body).queryByRole("alertdialog")).toBeNull();
    expect((view.getByRole("textbox", { name: "Path prefix" }) as HTMLInputElement).value).toBe(
      "/photos/",
    );

    flush(() => fireEvent.click(collapse()));
    flush(() => fireEvent.click(within(document.body).getByRole("button", { name: "Discard" })));
    const toggle = view.getByRole("button", { name: "Add file or command rule" });
    await waitFor(() => expect(document.activeElement).toBe(toggle));
    flush(() => fireEvent.click(toggle));
    expect((view.getByRole("textbox", { name: "Path prefix" }) as HTMLInputElement).value).toBe("");
  });

  it("shows only one quiet note when the account has no Local or SSH target", () => {
    const view = toolsRender({
      bots: [bot({ id: "b1", name: "Neha", computer: "h1" })],
      computers: [computer({ id: "h1", kind: "hosted", name: "Hosted" })],
      rules: [],
    });
    expect(
      view.getByText(
        "No saved permissions yet. Choose “Always allow” in a chat or add a file or command rule to see it here.",
      ),
    ).toBeTruthy();
    expect(
      view.getByText(
        "Files and commands run directly on hosted computers by default. Pair a local or SSH computer to set rules by path or command here.",
      ),
    ).toBeTruthy();
    expect(view.queryByRole("button", { name: "Add file or command rule" })).toBeNull();
    expect(view.queryByRole("button", { name: "Add rule" })).toBeNull();
  });

  it("does not call a paired but ungranted Computer missing", async () => {
    const onOpenComputers = vi.fn();
    const view = toolsRender({
      bots: [bot({ id: "b1", name: "Neha", computer: "h1" })],
      computers: [
        computer({ id: "h1", kind: "hosted", name: "Hosted" }),
        computer({ id: "p1", kind: "local", name: "pluto" }),
      ],
      onOpenComputers,
    });
    expect(view.queryByText(/Pair a local or SSH computer/)).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add file or command rule" })));
    expect(view.getByRole("button", { name: "Go to computer settings" })).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Go to computer settings" })));
    expect(onOpenComputers).toHaveBeenCalledOnce();
  });

  const PREVIEW_CASES = [
    { action: "Read files", key: "read", prefix: "/photos/" },
    { action: "Write files", key: "write", prefix: "/photos/" },
    { action: "List files", key: "list", prefix: "/photos/" },
    { action: "Run commands", key: "shell", prefix: "git status" },
  ].flatMap(({ action, key, prefix }) =>
    ["Ask first", "Allow"].flatMap((effectLabel) =>
      [false, true].map((hasPrefix) => ({
        action,
        key,
        prefix,
        effectLabel,
        effect: effectLabel === "Ask first" ? "ask" : "allow",
        hasPrefix,
      })),
    ),
  );

  it.each(PREVIEW_CASES)(
    "previews $action · $effectLabel · $hasPrefix with the exact sentence",
    async ({ action, key, prefix, effectLabel, effect, hasPrefix }) => {
      const view = toolsRender({
        bots: [bot()],
        computers: [computer()],
      });
      flush(() => fireEvent.click(view.getByRole("button", { name: "Add file or command rule" })));
      await pick(view, /^Action: /, action);
      await pick(view, /^Handling: /, effectLabel);
      if (hasPrefix) {
        const input = view.getByRole("textbox", {
          name: action === "Run commands" ? "Command prefix" : "Path prefix",
        });
        flush(() => fireEvent.input(input, { target: { value: `  ${prefix}  ` } }));
      }
      const expected = t(
        `settings.approvals.tools.preview.${key}.${hasPrefix ? "prefix" : "any"}.${effect}` as MessageKey,
        {
          bot: "Scout",
          computer: "Workstation",
          prefix,
        },
      );
      await waitFor(() => expect(view.getByText(expected)).toBeTruthy());
    },
  );

  it("replaces the preview with a red duplicate error and blocks saving", async () => {
    const match = rule({
      rule: "r1",
      effect: "ask",
      tool: "read_file",
      command_prefix: null,
      path_prefix: "/photos/",
      computer: "p1",
    });
    const view = toolsRender({
      bots: [bot()],
      computers: [computer()],
      rules: [match],
    });
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add file or command rule" })));
    const input = view.getByRole("textbox", { name: "Path prefix" });
    flush(() => fireEvent.input(input, { target: { value: "  /photos/  " } }));
    const duplicate = view.getByText("This rule already exists.");
    expect(duplicate.className).toContain("is-error");
    expect(view.queryByText(/Ask me before Scout reads/)).toBeNull();
    expect((view.getByRole("button", { name: "Add rule" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
  });

  it("collapses and resets after a successful save", async () => {
    const onAddRule = vi.fn(async () => true);
    const view = toolsRender({
      bots: [bot()],
      computers: [computer()],
      onAddRule,
    });
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add file or command rule" })));
    const input = view.getByRole("textbox", { name: "Path prefix" });
    flush(() => fireEvent.input(input, { target: { value: "/photos/" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add rule" })));
    await waitFor(() => expect(onAddRule).toHaveBeenCalledOnce());
    const toggle = await waitFor(() =>
      view.getByRole("button", { name: "Add file or command rule" }),
    );
    await waitFor(() => expect(document.activeElement).toBe(toggle));
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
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

  it("switches the computers relation note with the mode and hides the group without computers", async () => {
    const [mode, setMode] = createSignal<ApprovalMode>("standard");
    const onApprovalMode = vi.fn(async (next: ApprovalMode) => {
      setMode(next);
      return true;
    });
    const view = render(() => (
      <ApprovalsSection
        {...defaults({
          approvalMode: mode(),
          onApprovalMode,
          computers: [computer({ id: "p1", execution_policy: "ask_first" })],
        })}
      />
    ));
    expect(
      view.getByText(
        "Each local and SSH computer uses its setting below to decide whether to ask you first.",
      ),
    ).toBeTruthy();

    await chooseMode(view, "Auto review");
    await waitFor(() => expect(mode()).toBe("auto"));
    expect(
      view.getByText(
        "For “Ask every time”, the review model checks first. Approved “Ask once” Bots and “Run directly” computers run routine tasks without asking.",
      ),
    ).toBeTruthy();

    await chooseMode(view, "Minimal prompts");
    await waitFor(() => expect(mode()).toBe("never_ask"));
    expect(
      view.getByText(
        "In your own chats and clean schedules, local computers skip routine prompts; high-risk actions and SSH still ask.",
      ),
    ).toBeTruthy();
    expect(view.queryByText(/With Minimal prompts/)).toBeNull();
    view.unmount();

    const none = renderSection({ approvalMode: "auto", computers: [] });
    expect(none.queryByRole("heading", { name: "My computers" })).toBeNull();
    expect(none.queryByText(/review model checks first/)).toBeNull();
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
