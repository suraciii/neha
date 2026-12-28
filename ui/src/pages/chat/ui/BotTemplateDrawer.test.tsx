import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BotTemplateStatusResult, Commands, Computer } from "@/shared/api";
import { ApiError } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import type {
  BotTemplateCardReference,
  BotTemplateCardStatus,
  BotTemplateExportResult,
  BotTemplateImportResult,
  BotTemplatePreviewResult,
  BotTemplatePublishResult,
  TemplateSecretHit,
} from "../model/botTemplate";
import BotTemplateDrawer from "./BotTemplateDrawer";

const FILE_DIGEST = "a".repeat(64);
const UPLOAD_DIGEST = "b".repeat(64);
const EXPORT_DIGEST = "c".repeat(64);
const OTHER_DIGEST = "d".repeat(64);

const templateValue = {
  format: "neha-bot-template",
  version: 1,
  name: "Cart",
  description: "Keeps a shopping list.",
  instructions: "Answer in Chinese.",
  guidelines: ["Prefer Taobao.", "Keep answers short."],
  starter_prompts: ["Compare two headphones."],
  skills: [
    {
      name: "price-check",
      description: "Compare prices.",
      body: "# Price Check",
      references: [{ name: "platforms.md", content: "Taobao" }],
      scripts: [{ name: "parse.py", content: "print('hi')" }],
    },
  ],
  recommended_plugins: [{ plugin_id: "office", name: "Office", reason: "For sheets." }],
  setup_notes: ["Connect email."],
};
const templateBytes = new TextEncoder().encode(JSON.stringify(templateValue));

function summaryOf(overrides: Partial<BotTemplatePreviewResult["template"]> = {}) {
  return {
    name: "Cart",
    description: "Keeps a shopping list.",
    guidelines: 2,
    starter_prompts: 1,
    skills: 1,
    skill_scripts: 1,
    plugins: 1,
    setup_notes: 1,
    soft_warnings: 0,
    ...overrides,
  };
}

function previewOf(overrides: Partial<BotTemplatePreviewResult> = {}): BotTemplatePreviewResult {
  return {
    file: FILE_DIGEST,
    size: templateBytes.byteLength,
    template: summaryOf(),
    plugins: [
      {
        plugin_id: "office",
        name: "Office",
        reason: "For sheets.",
        state: "installed",
        installed_plugin: "pl-1",
        can_install: false,
      },
    ],
    can_install_plugins: true,
    skills_instructions_only: false,
    warnings: [],
    hard_blocked: false,
    ...overrides,
  };
}

function referenceOf(overrides: Partial<BotTemplateCardReference> = {}): BotTemplateCardReference {
  return {
    mode: "draft",
    summary: summaryOf(),
    file: FILE_DIGEST,
    size: templateBytes.byteLength,
    excluded_notes: 0,
    excluded_plugins: 0,
    ...overrides,
  };
}

function activeStatus(overrides: Partial<BotTemplateStatusResult> = {}): BotTemplateStatusResult {
  return {
    bot: "b1",
    url: "https://pages.example/t/token-1",
    published_at: "2026-01-02T03:04:00.000Z",
    updated_at: "2026-01-02T03:04:00.000Z",
    snapshot: EXPORT_DIGEST,
    ...overrides,
  };
}

function revokedStatus(): BotTemplateStatusResult {
  return {
    bot: "b1",
    published_at: "2026-01-02T03:04:00.000Z",
    updated_at: "2026-01-03T03:04:00.000Z",
    revoked_at: "2026-01-03T03:04:00.000Z",
  };
}

function localComputer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "p1",
    owner: "u1",
    kind: "local",
    online: true,
    working_dir: "/work",
    name: "Laptop",
    sharing: "shared",
    space: false,
    screen: false,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: true,
    supports_cwd: true,
    path_style: "posix",
    ...overrides,
  };
}

interface FetchPlan {
  bytes?: Uint8Array;
  preview?: BotTemplatePreviewResult;
  uploadFile?: string;
  uploadError?: { status: number; code: string; message: string };
  exportResult?: BotTemplateExportResult;
  exportBytes?: Uint8Array;
  importResult?: BotTemplateImportResult;
  publishResult?: BotTemplatePublishResult;
  publishError?: unknown;
}

function installFetch(plan: FetchPlan = {}) {
  const calls: { url: string; method: string; body?: unknown; headers?: HeadersInit }[] = [];
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const method = init?.method ?? "GET";
    calls.push({ url, method, body: init?.body, headers: init?.headers });
    if (method === "POST" && url === "/api/bot-template/files") {
      if (plan.uploadError) {
        return new Response(
          JSON.stringify({ code: plan.uploadError.code, message: plan.uploadError.message }),
          {
            status: plan.uploadError.status,
            headers: { "content-type": "application/json" },
          },
        );
      }
      const body = init?.body as Uint8Array;
      return new Response(
        JSON.stringify({ file: plan.uploadFile ?? UPLOAD_DIGEST, size: body.byteLength }),
        { status: 200, headers: { "content-type": "application/json" } },
      );
    }
    if (url === `/api/bot-template/files/${EXPORT_DIGEST}`) {
      return new Response(
        (plan.exportBytes ?? new TextEncoder().encode("{}")) as unknown as BodyInit,
        { status: 200 },
      );
    }
    if (url === `/api/bot-template/files/${FILE_DIGEST}`) {
      return new Response((plan.bytes ?? templateBytes) as unknown as BodyInit, { status: 200 });
    }
    return new Response(JSON.stringify({ code: "not_found", message: "missing" }), {
      status: 404,
      headers: { "content-type": "application/json" },
    });
  });
  globalThis.fetch = fetchMock as unknown as typeof fetch;
  return { fetchMock, calls };
}

function commandsFor(plan: FetchPlan = {}) {
  const calls: { name: string; args: Record<string, unknown> }[] = [];
  const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
    calls.push({ name, args });
    if (name === "bot_template_preview") return plan.preview ?? previewOf();
    if (name === "bot_template_export") {
      return (
        plan.exportResult ?? {
          file: EXPORT_DIGEST,
          file_name: "Cart.neha-bot",
          name: "Cart",
          size: 12,
          warnings: [],
        }
      );
    }
    if (name === "bot_template_import") {
      return (
        plan.importResult ?? {
          bot: "b-new",
          chat: "h-new",
          computer: "p1",
          name: "Cart",
          warnings: [],
          enabled_plugins: ["office"],
          skipped_plugins: [],
        }
      );
    }
    if (name === "bot_template_publish") {
      if (plan.publishError !== undefined) throw plan.publishError;
      return plan.publishResult ?? { bot: String(args.bot) };
    }
    throw new Error(`unexpected command ${name}`);
  });
  return { command, calls, commands: { command } as unknown as Commands };
}

const originalFetch = globalThis.fetch;
const originalCreateObjectURL = Object.getOwnPropertyDescriptor(URL, "createObjectURL");
const originalRevokeObjectURL = Object.getOwnPropertyDescriptor(URL, "revokeObjectURL");
const createObjectURL = vi.fn(() => "blob:template");
const revokeObjectURL = vi.fn();
const anchorClicks: { href: string; download: string }[] = [];
let clickSpy: ReturnType<typeof vi.spyOn>;

function click(element: Element | null): void {
  if (!element) throw new Error("missing element to click");
  flush(() => fireEvent.click(element));
}

function typeInto(element: Element | null, value: string): void {
  if (!element) throw new Error("missing field to type in");
  flush(() => fireEvent.input(element, { target: { value } }));
}

function pick(element: Element | null, value: string): void {
  if (!element) throw new Error("missing select");
  flush(() => fireEvent.change(element, { target: { value } }));
}

beforeEach(() => {
  setLocale("en-US");
  anchorClicks.length = 0;
  createObjectURL.mockClear();
  revokeObjectURL.mockClear();
  Object.defineProperty(URL, "createObjectURL", { configurable: true, value: createObjectURL });
  Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: revokeObjectURL });
  clickSpy = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
    this: HTMLAnchorElement,
  ) {
    anchorClicks.push({ href: this.href, download: this.download });
  });
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  clickSpy.mockRestore();
  globalThis.fetch = originalFetch;
});

afterAll(() => {
  if (originalCreateObjectURL) {
    Object.defineProperty(URL, "createObjectURL", originalCreateObjectURL);
  } else {
    Reflect.deleteProperty(URL, "createObjectURL");
  }
  if (originalRevokeObjectURL) {
    Object.defineProperty(URL, "revokeObjectURL", originalRevokeObjectURL);
  } else {
    Reflect.deleteProperty(URL, "revokeObjectURL");
  }
});

function mountDrawer(options: {
  reference?: BotTemplateCardReference;
  cardStatus?: BotTemplateCardStatus;
  plan?: FetchPlan;
  commands?: ReturnType<typeof commandsFor>["commands"];
  computers?: Computer[];
  publicPagesEnabled?: boolean;
  templateLink?: BotTemplateStatusResult | null | (() => BotTemplateStatusResult | null);
  onPublished?: () => Promise<void>;
  onClose?: () => void;
  onImported?: (result: BotTemplateImportResult) => void;
}) {
  const plan = options.plan ?? {};
  const fetchState = installFetch(plan);
  const commands = options.commands ?? commandsFor(plan).commands;
  const onClose = options.onClose ?? vi.fn();
  const onImported = options.onImported ?? vi.fn();
  const source = options.templateLink;
  const link = typeof source === "function" ? source : () => source ?? null;
  const view = render(() => (
    <BotTemplateDrawer
      reference={options.reference ?? referenceOf()}
      cardStatus={options.cardStatus}
      bot="b1"
      commands={commands}
      computers={options.computers ?? []}
      publicPagesEnabled={options.publicPagesEnabled}
      templateLink={link()}
      onPublished={options.onPublished}
      onClose={onClose}
      onImported={onImported}
    />
  ));
  return { view, ...fetchState, onClose, onImported, onPublished: options.onPublished };
}

async function waitForLoaded(view: { baseElement: HTMLElement }) {
  await waitFor(() =>
    expect(
      view.baseElement.querySelector<HTMLInputElement>('input[name="template_name"]')?.value,
    ).toBe("Cart"),
  );
}

async function waitForDraftLoaded(view: { baseElement: HTMLElement }) {
  await waitFor(() =>
    expect(view.baseElement.querySelector("[data-bot-copy-contents]")).not.toBeNull(),
  );
}

function draftSaveButton(view: { baseElement: HTMLElement }): HTMLButtonElement {
  const button = view.baseElement.querySelector<HTMLButtonElement>("[data-bot-copy-save]");
  if (!button) throw new Error("no draft save action");
  return button;
}

function openDraftEdit(view: { baseElement: HTMLElement }): void {
  click(view.baseElement.querySelector("[data-bot-copy-edit]"));
}

function openDraftContents(view: { baseElement: HTMLElement }): void {
  click(view.baseElement.querySelector("[data-bot-copy-contents] summary"));
}

function confirmCheckbox(view: { baseElement: HTMLElement }): HTMLInputElement | null {
  return view.baseElement.querySelector<HTMLInputElement>('input[name="template_confirm"]');
}

function primaryButton(): HTMLButtonElement {
  const button = document.querySelector<HTMLButtonElement>(
    ".bot-template-drawer .dialog__foot .btn--primary",
  );
  if (!button) throw new Error("no drawer primary action");
  return button;
}

function softWarning(): TemplateSecretHit {
  return {
    path: "guidelines[0]",
    severity: "soft_warning" as const,
    rule: "email",
    snippet: "a***@example.com",
  };
}

describe("BotTemplateDrawer in draft mode", () => {
  const exportResult: BotTemplateExportResult = {
    file: EXPORT_DIGEST,
    file_name: "Cart.neha-bot",
    name: "Cart Copy",
    size: 22,
    warnings: [softWarning()],
  };

  it("loads, edits, then downloads after confirming the export scan's soft warnings", async () => {
    const commands = commandsFor({ exportResult });
    const { view, calls } = mountDrawer({
      commands: commands.commands,
      plan: { exportResult },
    });
    await waitForDraftLoaded(view);

    expect(view.baseElement.textContent).toContain("Share a copy");
    expect(view.baseElement.textContent).toContain("Copy contents");
    expect(view.baseElement.textContent).toContain("No chats, files, or accounts.");
    expect(view.baseElement.textContent).not.toContain("A shared file can't be taken back.");
    expect(view.baseElement.textContent).toContain("Answer in Chinese.");
    expect(view.baseElement.textContent).toContain("This template includes skill scripts.");
    expect(view.baseElement.textContent).not.toContain("Possible personal details");
    expect(view.baseElement.querySelector('input[name="template_name"]')).toBeNull();

    openDraftEdit(view);
    const name = view.baseElement.querySelector<HTMLInputElement>('input[name="template_name"]');
    const description = view.baseElement.querySelector<HTMLInputElement>(
      'input[name="template_description"]',
    );
    expect(name?.value).toBe("Cart");
    expect(description?.value).toBe("Keeps a shopping list.");
    openDraftContents(view);
    expect(view.baseElement.textContent).toContain("Uncheck anything that should not be shared.");
    expect(
      view.baseElement.querySelector<HTMLInputElement>('input[name="template_guideline_0"]')
        ?.checked,
    ).toBe(true);
    expect(
      view.baseElement.querySelector<HTMLInputElement>('input[name="template_skill_0"]')?.checked,
    ).toBe(true);
    expect(
      view.baseElement.querySelector<HTMLInputElement>('input[name="template_plugin_office"]')
        ?.checked,
    ).toBe(true);
    expect(draftSaveButton(view).disabled).toBe(false);
    expect(draftSaveButton(view).textContent).toContain("Save copy file");

    typeInto(name, "Cart Copy");
    typeInto(description, "Clean cart.");
    click(view.baseElement.querySelector('input[name="template_guideline_1"]'));
    click(view.baseElement.querySelector('input[name="template_skill_0"]'));
    click(view.baseElement.querySelector('input[name="template_plugin_office"]'));
    expect(
      view.baseElement.querySelector<HTMLInputElement>('input[name="template_guideline_1"]')
        ?.checked,
    ).toBe(false);
    expect(confirmCheckbox(view)).toBeNull();

    // The first press uploads and exports; the export answer's soft warning is
    // authoritative for this revision and blocks the download until confirmed.
    click(draftSaveButton(view));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Possible personal details"),
    );
    expect(view.baseElement.textContent).toContain("guidelines[0]");
    expect(view.baseElement.textContent).toContain("a***@example.com");
    expect(confirmCheckbox(view)?.checked).toBe(false);
    expect(draftSaveButton(view).disabled).toBe(true);
    expect(createObjectURL).not.toHaveBeenCalled();
    expect(anchorClicks).toEqual([]);
    expect(calls.some((call) => call.url === `/api/bot-template/files/${EXPORT_DIGEST}`)).toBe(
      false,
    );

    const upload = calls.find((call) => call.method === "POST");
    expect(upload?.url).toBe("/api/bot-template/files");
    const uploaded = JSON.parse(new TextDecoder().decode(upload?.body as Uint8Array)) as Record<
      string,
      unknown
    >;
    expect(uploaded).toMatchObject({
      format: "neha-bot-template",
      version: 1,
      name: "Cart Copy",
      description: "Clean cart.",
      instructions: "Answer in Chinese.",
      guidelines: ["Prefer Taobao."],
      starter_prompts: ["Compare two headphones."],
      setup_notes: ["Connect email."],
    });
    expect(uploaded.skills).toBeUndefined();
    expect(uploaded.recommended_plugins).toBeUndefined();
    expect(commands.calls.map((call) => call.name)).toEqual([
      "bot_template_preview",
      "bot_template_export",
    ]);
    expect(commands.calls[1]?.args).toEqual({
      bot: "b1",
      raw: false,
      file: UPLOAD_DIGEST,
    });

    // Confirming the unchanged revision reruns the upload and export, then
    // downloads the file the export returned.
    click(confirmCheckbox(view));
    await waitFor(() => expect(draftSaveButton(view).disabled).toBe(false));
    click(draftSaveButton(view));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Saved Cart.neha-bot"));
    expect(commands.calls.filter((call) => call.name === "bot_template_export")).toHaveLength(2);
    expect(calls.filter((call) => call.method === "POST")).toHaveLength(2);
    expect(calls.some((call) => call.url === `/api/bot-template/files/${EXPORT_DIGEST}`)).toBe(
      true,
    );
    expect(createObjectURL).toHaveBeenCalled();
    expect(anchorClicks).toEqual([{ href: "blob:template", download: "Cart.neha-bot" }]);
  });

  it("downloads directly after an edit when the export scan reports no soft warnings", async () => {
    const exportResult: BotTemplateExportResult = {
      file: EXPORT_DIGEST,
      file_name: "Cart.neha-bot",
      name: "Cart",
      size: 22,
      warnings: [],
    };
    const commands = commandsFor({ exportResult });
    const { view } = mountDrawer({
      commands: commands.commands,
      plan: { exportResult },
    });
    await waitForDraftLoaded(view);
    openDraftEdit(view);
    typeInto(view.baseElement.querySelector('input[name="template_description"]'), "Clean cart.");
    click(draftSaveButton(view));
    await waitFor(() =>
      expect(anchorClicks).toEqual([{ href: "blob:template", download: "Cart.neha-bot" }]),
    );
    expect(confirmCheckbox(view)).toBeNull();
    expect(commands.calls.filter((call) => call.name === "bot_template_export")).toHaveLength(1);
  });

  it("confirms initial preview warnings, and an edit clears the confirmation and rescans", async () => {
    const preview = previewOf({ warnings: [softWarning()] });
    const commands = commandsFor({ preview, exportResult });
    const { view, calls } = mountDrawer({
      commands: commands.commands,
      plan: { preview, exportResult },
    });
    await waitForDraftLoaded(view);
    expect(view.baseElement.textContent).toContain("Possible personal details");
    expect(confirmCheckbox(view)?.checked).toBe(false);
    expect(draftSaveButton(view).disabled).toBe(true);

    click(confirmCheckbox(view));
    await waitFor(() => expect(draftSaveButton(view).disabled).toBe(false));
    click(draftSaveButton(view));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Saved Cart.neha-bot"));
    expect(anchorClicks).toHaveLength(1);
    expect(commands.calls.filter((call) => call.name === "bot_template_export")).toHaveLength(1);
    const downloads = () =>
      calls.filter((call) => call.url === `/api/bot-template/files/${EXPORT_DIGEST}`).length;
    expect(downloads()).toBe(1);

    // An edit invalidates the stale findings and the earlier confirmation.
    openDraftEdit(view);
    typeInto(
      view.baseElement.querySelector('input[name="template_description"]'),
      "Clean cart again.",
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).not.toContain("Possible personal details"),
    );
    expect(confirmCheckbox(view)).toBeNull();
    expect(draftSaveButton(view).disabled).toBe(false);

    // The next press rescans the edited template and needs a fresh confirm.
    click(draftSaveButton(view));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Possible personal details"),
    );
    expect(confirmCheckbox(view)?.checked).toBe(false);
    expect(draftSaveButton(view).disabled).toBe(true);
    expect(commands.calls.filter((call) => call.name === "bot_template_export")).toHaveLength(2);
    expect(downloads()).toBe(1);
    expect(anchorClicks).toHaveLength(1);

    click(confirmCheckbox(view));
    await waitFor(() => expect(draftSaveButton(view).disabled).toBe(false));
    click(draftSaveButton(view));
    await waitFor(() => expect(anchorClicks).toHaveLength(2));
    expect(commands.calls.filter((call) => call.name === "bot_template_export")).toHaveLength(3);
  });

  it("shows the upload refusal and downloads nothing when an edit hard-blocks the template", async () => {
    const uploadError = {
      status: 400,
      code: "invalid_argument",
      message: "the template carries credentials at description",
    };
    const commands = commandsFor({});
    const { view, calls } = mountDrawer({
      commands: commands.commands,
      plan: { uploadError },
    });
    await waitForDraftLoaded(view);
    openDraftEdit(view);
    typeInto(
      view.baseElement.querySelector('input[name="template_description"]'),
      "Email me at a@example.com",
    );
    click(draftSaveButton(view));
    await waitFor(() =>
      expect(
        view.baseElement.querySelector<HTMLElement>("[data-template-action-error]")?.textContent,
      ).toBe(uploadError.message),
    );
    expect(calls.filter((call) => call.method === "POST")).toHaveLength(1);
    expect(commands.calls.some((call) => call.name === "bot_template_export")).toBe(false);
    expect(createObjectURL).not.toHaveBeenCalled();
    expect(anchorClicks).toEqual([]);
  });

  it("hides raw template contents and offers no action when the preview reports a hard block", async () => {
    const hardPreview = previewOf({
      hard_blocked: true,
      warnings: [
        {
          path: "instructions",
          severity: "hard_block",
          rule: "api_key",
          snippet: "sk-[redacted]",
        },
      ],
    });
    const commands = commandsFor({ preview: hardPreview });
    const { view, calls } = mountDrawer({
      commands: commands.commands,
      plan: { preview: hardPreview },
    });
    await waitFor(() => expect(view.baseElement.textContent).toContain("Credentials found"));
    expect(view.baseElement.textContent).toContain("This template contains credentials");
    expect(view.baseElement.textContent).toContain("instructions");
    expect(view.baseElement.textContent).toContain("sk-[redacted]");
    // Raw template-derived text never renders for a blocked preview.
    expect(view.baseElement.textContent).not.toContain("Answer in Chinese.");
    expect(view.baseElement.textContent).not.toContain("Keeps a shopping list.");
    expect(view.baseElement.textContent).not.toContain("Prefer Taobao.");
    expect(view.baseElement.textContent).not.toContain("Compare two headphones.");
    expect(view.baseElement.textContent).not.toContain("Connect email.");
    expect(view.baseElement.querySelector("[data-bot-copy-contents]")).toBeNull();
    expect(view.baseElement.querySelector("[data-bot-copy-save]")).toBeNull();
    expect(view.baseElement.querySelector(".bot-template-drawer .dialog__foot")).toBeNull();
    expect(view.baseElement.querySelector('input[name="template_name"]')).toBeNull();
    expect(view.baseElement.querySelector('input[name="template_description"]')).toBeNull();
    expect(view.baseElement.querySelector('input[name="template_confirm"]')).toBeNull();
    expect(calls.filter((call) => call.method === "POST")).toEqual([]);
    expect(commands.calls.some((call) => call.name === "bot_template_export")).toBe(false);
  });

  it("keeps the sheet busy and ignores close and backdrop during a save", async () => {
    let resolveExport: ((value: BotTemplateExportResult) => void) | undefined;
    const deferred = new Promise<BotTemplateExportResult>((resolve) => {
      resolveExport = resolve;
    });
    const preview = previewOf();
    const calls: string[] = [];
    const command = vi.fn(async (name: string) => {
      calls.push(name);
      if (name === "bot_template_preview") return preview;
      if (name === "bot_template_export") return deferred;
      throw new Error(`unexpected command ${name}`);
    });
    const onClose = vi.fn();
    const { view } = mountDrawer({
      commands: { command } as unknown as Commands,
      onClose,
    });
    await waitForDraftLoaded(view);
    click(draftSaveButton(view));
    await waitFor(() => expect(calls).toContain("bot_template_export"));
    const dialog = document.querySelector<HTMLElement>(".bot-template-drawer");
    expect(dialog?.getAttribute("aria-busy")).toBe("true");
    expect(dialog?.querySelector<HTMLButtonElement>(".dialog__close")?.disabled).toBe(true);
    fireEvent.pointerDown(document.querySelector(".dialog-layer") as HTMLElement);
    expect(onClose).not.toHaveBeenCalled();
    flush(() => resolveExport?.({ ...exportResult, warnings: [] }));
    await waitFor(() => expect(dialog?.getAttribute("aria-busy")).toBe("false"));
    expect(anchorClicks).toHaveLength(1);
  });
});

describe("BotTemplateDrawer public template link", () => {
  const cleanExport: BotTemplateExportResult = {
    file: EXPORT_DIGEST,
    file_name: "Cart.neha-bot",
    name: "Cart",
    size: 22,
    warnings: [],
  };

  function mountHosted(
    options: {
      link?: BotTemplateStatusResult | null;
      exportResult?: BotTemplateExportResult;
      plan?: FetchPlan;
      publishError?: unknown;
      afterPublish?: (setLink: (value: BotTemplateStatusResult | null) => void) => void;
      onPublishedError?: unknown;
    } = {},
  ) {
    const [link, setLink] = createSignal<BotTemplateStatusResult | null>(
      options.link ?? { bot: "b1" },
    );
    const plan: FetchPlan = {
      ...options.plan,
      exportResult: options.exportResult ?? cleanExport,
      publishError: options.publishError,
    };
    const commands = commandsFor(plan);
    const onPublished = vi.fn(async () => {
      if (options.onPublishedError !== undefined) throw options.onPublishedError;
      options.afterPublish?.(setLink);
    });
    const mounted = mountDrawer({
      plan,
      commands: commands.commands,
      publicPagesEnabled: true,
      templateLink: () => link(),
      onPublished,
    });
    return { ...mounted, commands, onPublished, link, setLink };
  }

  it("publishes a hosted draft after the export scan and shows the live link", async () => {
    const harness = mountHosted({
      afterPublish: (setLink) => setLink(activeStatus()),
    });
    await waitForDraftLoaded(harness.view);
    const root = harness.view.baseElement;
    expect(primaryButton().textContent).toBe("Publish");
    expect(root.querySelector("[data-template-publish-hint]")?.textContent).toContain(
      "Publishing creates a public link anyone can import from",
    );
    expect(root.querySelector("[data-bot-copy-save]")?.textContent).toBe("Save copy file");

    click(primaryButton());
    await waitFor(() => expect(harness.onPublished).toHaveBeenCalled());
    expect(harness.commands.calls.map((call) => call.name)).toEqual([
      "bot_template_preview",
      "bot_template_export",
      "bot_template_publish",
    ]);
    expect(harness.commands.calls[2]?.args).toEqual({ bot: "b1", file: EXPORT_DIGEST });
    const upload = harness.calls.find((call) => call.method === "POST");
    expect(upload?.url).toBe("/api/bot-template/files");

    await waitFor(() => expect(primaryButton().textContent).toBe("Save copy file"));
    expect(root.textContent).toContain("Published. The link now shows this template.");
    const link = root.querySelector<HTMLElement>('[data-template-link="active"]');
    expect(link?.querySelector(".bot-template-link__address")?.textContent).toBe(
      "https://pages.example/t/token-1",
    );
    expect(link?.querySelector(".bot-template-link__qr")).toBeTruthy();
    expect(harness.onClose).not.toHaveBeenCalled();

    // The published view no longer publishes; its main action downloads.
    click(primaryButton());
    await waitFor(() => expect(anchorClicks).toHaveLength(1));
    expect(
      harness.commands.calls.filter((call) => call.name === "bot_template_publish"),
    ).toHaveLength(1);
  });

  it("updates an active link whose snapshot differs and keeps the address", async () => {
    const harness = mountHosted({
      link: activeStatus({ snapshot: OTHER_DIGEST }),
      afterPublish: (setLink) => setLink(activeStatus({ snapshot: EXPORT_DIGEST })),
    });
    await waitForDraftLoaded(harness.view);
    const root = harness.view.baseElement;
    expect(primaryButton().textContent).toBe("Update link");
    expect(root.querySelector("[data-template-publish-hint]")?.textContent).toBe(
      "Updating replaces what the link shows. The link address stays the same.",
    );
    expect(
      root.querySelector('[data-template-link="active"] .bot-template-link__address')?.textContent,
    ).toBe("https://pages.example/t/token-1");
    // While reviewing a newer draft to update an existing link, keep the review
    // compact without showing the full QR code until the update is published.
    expect(root.querySelector('[data-template-link="active"] .bot-template-link__qr')).toBeNull();

    click(primaryButton());
    await waitFor(() => expect(harness.onPublished).toHaveBeenCalled());
    expect(
      harness.commands.calls.find((call) => call.name === "bot_template_publish")?.args,
    ).toEqual({ bot: "b1", file: EXPORT_DIGEST });
    await waitFor(() => expect(primaryButton().textContent).toBe("Save copy file"));
    expect(
      root.querySelector('[data-template-link="active"] .bot-template-link__address')?.textContent,
    ).toBe("https://pages.example/t/token-1");
    expect(root.querySelector('[data-template-link="active"] .bot-template-link__qr')).toBeTruthy();
  });

  it("waits for the export scan's soft-warning confirmation before publishing", async () => {
    const harness = mountHosted({
      exportResult: { ...cleanExport, warnings: [softWarning()] },
      afterPublish: (setLink) => setLink(activeStatus()),
    });
    await waitForDraftLoaded(harness.view);

    click(primaryButton());
    await waitFor(() =>
      expect(harness.view.baseElement.textContent).toContain("Possible personal details"),
    );
    expect(confirmCheckbox(harness.view)?.checked).toBe(false);
    expect(primaryButton().disabled).toBe(true);
    expect(harness.commands.calls.some((call) => call.name === "bot_template_publish")).toBe(false);
    expect(
      harness.commands.calls.filter((call) => call.name === "bot_template_export"),
    ).toHaveLength(1);

    click(confirmCheckbox(harness.view));
    await waitFor(() => expect(primaryButton().disabled).toBe(false));
    click(primaryButton());
    await waitFor(() => expect(harness.onPublished).toHaveBeenCalled());
    expect(
      harness.commands.calls.filter((call) => call.name === "bot_template_export"),
    ).toHaveLength(2);
    expect(
      harness.commands.calls.filter((call) => call.name === "bot_template_publish"),
    ).toHaveLength(1);
    expect(harness.view.baseElement.textContent).toContain(
      "Published. The link now shows this template.",
    );
  });

  it("shows a publish refusal and stays open with the draft", async () => {
    const harness = mountHosted({
      publishError: new ApiError(
        400,
        "invalid_argument",
        "the template carries credentials at instructions",
      ),
    });
    await waitForDraftLoaded(harness.view);
    click(primaryButton());
    await waitFor(() =>
      expect(
        harness.view.baseElement.querySelector("[data-template-action-error]")?.textContent,
      ).toBe("the template carries credentials at instructions"),
    );
    expect(harness.onPublished).not.toHaveBeenCalled();
    expect(harness.view.baseElement.querySelector(".bot-template-drawer")).not.toBeNull();
    expect(primaryButton().textContent).toBe("Publish");
    expect(harness.view.baseElement.querySelector("[data-template-published]")).toBeNull();
  });

  it("shows an upload refusal and publishes nothing", async () => {
    const harness = mountHosted({
      plan: {
        uploadError: {
          status: 400,
          code: "invalid_argument",
          message: "the template carries credentials at description",
        },
      },
    });
    await waitForDraftLoaded(harness.view);
    click(primaryButton());
    await waitFor(() =>
      expect(
        harness.view.baseElement.querySelector("[data-template-action-error]")?.textContent,
      ).toBe("the template carries credentials at description"),
    );
    expect(harness.commands.calls.some((call) => call.name === "bot_template_publish")).toBe(false);
    expect(primaryButton().textContent).toBe("Publish");
  });

  it("reports a failed status read after publishing and stays open", async () => {
    const harness = mountHosted({
      onPublishedError: new ApiError(503, "unavailable", "status unavailable"),
    });
    await waitForDraftLoaded(harness.view);
    click(primaryButton());
    await waitFor(() =>
      expect(
        harness.view.baseElement.querySelector("[data-template-action-error]")?.textContent,
      ).toBeTruthy(),
    );
    expect(harness.commands.calls.some((call) => call.name === "bot_template_publish")).toBe(true);
    expect(primaryButton().textContent).toBe("Publish");
    expect(harness.view.baseElement.querySelector("[data-template-published]")).toBeNull();
  });

  it("keeps the offline download as a secondary action on a hosted draft", async () => {
    const harness = mountHosted();
    await waitForDraftLoaded(harness.view);
    const secondary =
      harness.view.baseElement.querySelector<HTMLButtonElement>("[data-bot-copy-save]");
    expect(secondary?.textContent).toBe("Save copy file");
    click(secondary ?? null);
    await waitFor(() => expect(anchorClicks).toHaveLength(1));
    expect(harness.commands.calls.some((call) => call.name === "bot_template_publish")).toBe(false);
  });

  it("shows the published state without Publish or Update and keeps Download available", async () => {
    const harness = mountDrawer({
      commands: commandsFor({}).commands,
      publicPagesEnabled: true,
      templateLink: activeStatus({ snapshot: FILE_DIGEST }),
    });
    await waitForDraftLoaded(harness.view);
    const root = harness.view.baseElement;
    expect(root.querySelector(".dialog__title")?.textContent).toBe("Copy details");
    const link = root.querySelector<HTMLElement>('[data-template-link="active"]');
    expect(link?.querySelector(".bot-template-link__address")?.textContent).toBe(
      "https://pages.example/t/token-1",
    );
    expect(link?.querySelector(".bot-template-link__qr")).toBeTruthy();
    expect(root.querySelector("[data-template-publish-hint]")).toBeNull();
    expect(root.textContent).not.toContain("Update link");
    expect(primaryButton().textContent).toBe("Save copy file");
    const footer = [...root.querySelectorAll<HTMLButtonElement>(".dialog__foot .btn")].map(
      (button) => button.textContent,
    );
    expect(footer).toEqual(["Save copy file"]);

    click(primaryButton());
    await waitFor(() => expect(anchorClicks).toHaveLength(1));
  });

  it("keeps the offline download when the Space does not serve public links", async () => {
    const commands = commandsFor({});
    const harness = mountDrawer({
      commands: commands.commands,
      publicPagesEnabled: false,
      templateLink: activeStatus(),
    });
    await waitForDraftLoaded(harness.view);
    expect(harness.view.baseElement.querySelector("[data-template-link]")).toBeNull();
    expect(primaryButton().textContent).toBe("Save copy file");
    fireEvent.click(primaryButton());
    await waitFor(() => expect(anchorClicks).toHaveLength(1));
    expect(commands.calls.some((call) => call.name === "bot_template_publish")).toBe(false);
  });

  it("offers Publish again after a revoked link and shows the revoked state", async () => {
    const [link, setLink] = createSignal<BotTemplateStatusResult | null>(revokedStatus());
    const commands = commandsFor({});
    const harness = mountDrawer({
      commands: commands.commands,
      publicPagesEnabled: true,
      templateLink: () => link(),
      onPublished: async () => {
        setLink(activeStatus());
      },
    });
    await waitForDraftLoaded(harness.view);
    const root = harness.view.baseElement;
    expect(primaryButton().textContent).toBe("Publish");
    expect(root.querySelector('[data-template-link="revoked"]')?.textContent).toContain("Revoked");
    expect(root.querySelector('[data-template-link="revoked"]')?.textContent).toContain(
      "The previous public link was revoked. Publishing creates a new link.",
    );
    expect(root.querySelector("[data-template-publish-hint]")).toBeNull();
    expect(root.querySelector(".bot-template-link")).toBeNull();

    fireEvent.click(primaryButton());
    await waitFor(() => expect(primaryButton().textContent).toBe("Save copy file"));
    expect(root.querySelector("[data-template-published]")).toBeTruthy();
  });
});

describe("BotTemplateDrawer in import mode", () => {
  const githubPlugin = {
    plugin_id: "github",
    name: "GitHub",
    reason: "For repos.",
    state: "available" as const,
    installed_plugin: null,
    can_install: true,
  };
  const mysteryPlugin = {
    plugin_id: "mystery",
    name: "Mystery",
    reason: "",
    state: "unknown" as const,
    installed_plugin: null,
    can_install: false,
  };

  it("refuses an import preview that belongs to another digest", async () => {
    const stalePreview = previewOf({ file: "f".repeat(64) });
    const commands = commandsFor({ preview: stalePreview });
    const onImported = vi.fn();
    const { view } = mountDrawer({
      reference: referenceOf({ mode: "import" }),
      commands: commands.commands,
      plan: { preview: stalePreview },
      onImported,
    });
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("This template could not be read."),
    );
    expect(view.baseElement.querySelector('input[name="template_name"]')).toBeNull();
    expect(view.baseElement.querySelector('input[name="template_confirm"]')).toBeNull();
    expect(commands.calls.some((call) => call.name === "bot_template_import")).toBe(false);
    expect(onImported).not.toHaveBeenCalled();
  });

  it("ignores an import answer after the drawer closes", async () => {
    let resolveImport: ((value: BotTemplateImportResult) => void) | undefined;
    const deferred = new Promise<BotTemplateImportResult>((resolve) => {
      resolveImport = resolve;
    });
    const preview = previewOf();
    const calls: string[] = [];
    const command = vi.fn(async (name: string) => {
      calls.push(name);
      if (name === "bot_template_preview") return preview;
      if (name === "bot_template_import") return deferred;
      throw new Error(`unexpected command ${name}`);
    });
    const onImported = vi.fn();
    const onClose = vi.fn();
    const { view } = mountDrawer({
      reference: referenceOf({ mode: "import" }),
      commands: { command } as unknown as Commands,
      onImported,
      onClose,
    });
    await waitForLoaded(view);
    click(primaryButton());
    await waitFor(() => expect(calls).toContain("bot_template_import"));
    view.unmount();
    flush(() =>
      resolveImport?.({
        bot: "b-new",
        chat: "h-new",
        computer: "p1",
        name: "Cart",
        warnings: [],
        enabled_plugins: [],
        skipped_plugins: [],
      }),
    );
    await Promise.resolve();
    expect(onImported).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
  });

  it("imports with the chosen name, Computer, and plugins", async () => {
    const preview = previewOf({
      plugins: [
        {
          plugin_id: "office",
          name: "Office",
          reason: "For sheets.",
          state: "installed",
          installed_plugin: "pl-1",
          can_install: false,
        },
        githubPlugin,
        mysteryPlugin,
      ],
      can_install_plugins: true,
      skills_instructions_only: true,
      warnings: [softWarning()],
    });
    const importResult: BotTemplateImportResult = {
      bot: "b-new",
      chat: "h-new",
      computer: "p1",
      name: "Imported Cart",
      warnings: [softWarning()],
      enabled_plugins: ["github"],
      skipped_plugins: [],
    };
    const commands = commandsFor({ preview, importResult });
    const onImported = vi.fn();
    const onClose = vi.fn();
    const { view, calls } = mountDrawer({
      reference: referenceOf({ mode: "import" }),
      commands: commands.commands,
      plan: { preview, importResult },
      computers: [localComputer()],
      onImported,
      onClose,
    });
    await waitForLoaded(view);

    expect(view.baseElement.textContent).toContain("Import template");
    expect(view.baseElement.textContent).toContain("This Space keeps Skills as instructions only");
    expect(view.baseElement.textContent).toContain("Installed");
    expect(view.baseElement.textContent).toContain("Available to install");
    expect(view.baseElement.textContent).toContain("Not available");
    expect(view.baseElement.textContent).toContain("Choosing an available plugin installs it");
    expect(view.baseElement.textContent).toContain("This Space does not have this plugin");

    const installed = view.baseElement.querySelector<HTMLInputElement>(
      'input[name="import_plugin_office"]',
    );
    const available = view.baseElement.querySelector<HTMLInputElement>(
      'input[name="import_plugin_github"]',
    );
    const unknown = view.baseElement.querySelector<HTMLInputElement>(
      'input[name="import_plugin_mystery"]',
    );
    expect(installed?.checked).toBe(true);
    expect(available?.checked).toBe(false);
    expect(available?.disabled).toBe(false);
    expect(unknown?.disabled).toBe(true);
    expect(view.baseElement.querySelector('input[name="template_confirm"]')).not.toBeNull();
    expect(primaryButton().disabled).toBe(true);

    typeInto(view.baseElement.querySelector('input[name="template_name"]'), "Imported Cart");
    click(installed);
    click(available);
    pick(view.baseElement.querySelector('select[name="template_computer"]'), "p1");
    click(view.baseElement.querySelector('input[name="template_confirm"]'));
    await waitFor(() => expect(primaryButton().disabled).toBe(false));
    expect(primaryButton().textContent).toBe("Import Bot");

    click(primaryButton());
    await waitFor(() => expect(onImported).toHaveBeenCalledWith(importResult));
    expect(onClose).toHaveBeenCalled();
    const imported = commands.calls.find((call) => call.name === "bot_template_import");
    expect(imported?.args).toEqual({
      file: FILE_DIGEST,
      name: "Imported Cart",
      computer: "p1",
      plugins: ["github"],
    });
    expect(calls.filter((call) => call.method === "POST")).toEqual([]);
  });

  it("sends an explicit empty plugin list when every recommended plugin is unchecked", async () => {
    const preview = previewOf();
    const importResult: BotTemplateImportResult = {
      bot: "b-new",
      chat: "h-new",
      computer: "p5",
      name: "Cart",
      warnings: [],
      enabled_plugins: [],
      skipped_plugins: [],
    };
    const commands = commandsFor({ preview, importResult });
    const onImported = vi.fn();
    const { view } = mountDrawer({
      reference: referenceOf({ mode: "import" }),
      commands: commands.commands,
      plan: { preview, importResult },
      onImported,
    });
    await waitForLoaded(view);
    const installed = view.baseElement.querySelector<HTMLInputElement>(
      'input[name="import_plugin_office"]',
    );
    expect(installed?.checked).toBe(true);
    click(installed);
    expect(installed?.checked).toBe(false);
    await waitFor(() => expect(primaryButton().disabled).toBe(false));

    click(primaryButton());
    await waitFor(() => expect(onImported).toHaveBeenCalledWith(importResult));
    const imported = commands.calls.find((call) => call.name === "bot_template_import");
    expect(imported?.args).toEqual({
      file: FILE_DIGEST,
      name: "Cart",
      plugins: [],
    });
  });

  const disabledInstalled = {
    plugin_id: "office-off",
    name: "Office",
    reason: "For sheets.",
    state: "available" as const,
    installed_plugin: "pl-disabled",
    can_install: false,
  };

  it("shows a disabled installed plugin with the enable note and no install choice for an Admin", async () => {
    const preview = previewOf({
      plugins: [disabledInstalled],
      can_install_plugins: true,
    });
    const commands = commandsFor({ preview });
    const onImported = vi.fn();
    const { view } = mountDrawer({
      reference: referenceOf({ mode: "import" }),
      commands: commands.commands,
      plan: { preview },
      onImported,
    });
    await waitForLoaded(view);
    const root = view.baseElement;
    expect(root.querySelector('input[name="import_plugin_office-off"]')).toBeNull();
    expect(root.textContent).toContain("Installed, disabled");
    expect(root.textContent).toContain(
      "This plugin is installed in this Space but is turned off. A Space Admin needs to enable it before the new Bot can use it.",
    );
    expect(root.textContent).not.toContain("A Space Admin needs to install this plugin");
    expect(root.textContent).not.toContain("Choosing an available plugin installs it");
    expect(root.textContent).not.toContain("Some plugins are not installed");
    expect(primaryButton().disabled).toBe(false);

    click(primaryButton());
    await waitFor(() => expect(onImported).toHaveBeenCalled());
    expect(commands.calls.find((call) => call.name === "bot_template_import")?.args).toEqual({
      file: FILE_DIGEST,
      name: "Cart",
      plugins: [],
    });
  });

  it("keeps the disabled enable note for a Member without the admin-install hint", async () => {
    const preview = previewOf({
      plugins: [disabledInstalled],
      can_install_plugins: false,
    });
    const commands = commandsFor({ preview });
    const { view } = mountDrawer({
      reference: referenceOf({ mode: "import" }),
      commands: commands.commands,
      plan: { preview },
    });
    await waitForLoaded(view);
    const root = view.baseElement;
    expect(root.querySelector('input[name="import_plugin_office-off"]')).toBeNull();
    expect(root.textContent).toContain("Installed, disabled");
    expect(root.textContent).toContain(
      "This plugin is installed in this Space but is turned off. A Space Admin needs to enable it before the new Bot can use it.",
    );
    expect(root.textContent).not.toContain("A Space Admin needs to install this plugin");
    expect(root.textContent).not.toContain("Some plugins are not installed");
    expect(primaryButton().disabled).toBe(false);
  });

  it("keeps a member's available plugin disabled with the Admin hint", async () => {
    const preview = previewOf({
      plugins: [{ ...githubPlugin, can_install: false }],
      can_install_plugins: false,
    });
    const commands = commandsFor({ preview });
    const { view } = mountDrawer({
      reference: referenceOf({ mode: "import" }),
      commands: commands.commands,
      plan: { preview },
    });
    await waitForLoaded(view);
    expect(view.baseElement.textContent).toContain(
      "A Space Admin needs to install this plugin. You can still create the Bot.",
    );
    expect(view.baseElement.textContent).toContain("Some plugins are not installed in this Space");
    const available = view.baseElement.querySelector<HTMLInputElement>(
      'input[name="import_plugin_github"]',
    );
    expect(available?.disabled).toBe(true);
    expect(available?.checked).toBe(false);
  });

  it("titles the drawer Copy details for replaced and revoked cards", async () => {
    for (const cardStatus of ["replaced", "revoked"] as const) {
      const { view } = mountDrawer({
        reference: referenceOf({ mode: "draft" }),
        cardStatus,
        publicPagesEnabled: true,
        plan: { preview: previewOf() },
      });
      await waitForDraftLoaded(view);
      expect(view.baseElement.querySelector(".dialog__title")?.textContent?.trim()).toBe(
        "Copy details",
      );
      cleanup();
      document.body.replaceChildren();
    }
  });
});
