import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BotTemplatePreviewResult } from "@/pages/chat";
import { ApiError, type Commands, type Computer } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import NewBotForm from "./NewBotForm";

function computerOf(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "p1",
    owner: "u1",
    kind: "local",
    online: true,
    workspace: "/work",
    name: "Workstation",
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

const localOne = computerOf({ id: "p1", name: "Laptop" });
const hostedDefault = computerOf({
  id: "p5",
  kind: "hosted",
  name: "Space Computer",
  space: true,
});
const DIGEST = "e".repeat(64);
const originalFetch = globalThis.fetch;

function renderForm(
  computers: Computer[] | (() => Computer[]),
  options: {
    defaultPersonalModelLabel?: string;
    commands?: Commands;
    onCreateFromTemplate?: (
      file: string,
      name: string,
      computer?: string,
      plugins?: string[],
    ) => Promise<string | null>;
    onCreated?: () => void;
  } = {},
) {
  const list = typeof computers === "function" ? computers : () => computers;
  const commands =
    options.commands ?? ({ command: vi.fn(async () => ({})) } as unknown as Commands);
  return render(() => (
    <NewBotForm
      computers={list()}
      commands={commands}
      defaultPersonalModelLabel={options.defaultPersonalModelLabel}
      onCreate={async () => null}
      onCreateFromTemplate={options.onCreateFromTemplate}
      onCancel={() => {}}
      onCreated={options.onCreated ?? (() => {})}
    />
  ));
}

function computerSelect(): HTMLSelectElement {
  const select = document.querySelector<HTMLSelectElement>('select[name="bot_computer"]');
  if (!select) throw new Error("no Computer select");
  return select;
}

function confirmButton(): HTMLButtonElement {
  const button = document.querySelector<HTMLButtonElement>(".roster-create__foot .btn--primary");
  if (!button) throw new Error("no create button");
  return button;
}

function click(element: Element | null): void {
  if (!element) throw new Error("missing element to click");
  flush(() => fireEvent.click(element));
}

function segmented(label: string): HTMLButtonElement {
  const button = [...document.querySelectorAll<HTMLButtonElement>(".segmented__item")].find(
    (candidate) => candidate.textContent === label,
  );
  if (!button) throw new Error(`no segmented item ${label}`);
  return button;
}

const templateValue = {
  format: "neha-bot-template",
  version: 1,
  name: "Cart",
  description: "Keeps a shopping list.",
  instructions: "Answer in Chinese.",
  guidelines: ["Prefer Taobao."],
  starter_prompts: ["Compare two headphones."],
  skills: [
    {
      name: "price-check",
      description: "Compare prices.",
      body: "# Price Check",
      scripts: [{ name: "parse.py", content: "print('hello')" }],
    },
  ],
  recommended_plugins: [
    { plugin_id: "office", name: "Office", reason: "For sheets." },
    { plugin_id: "github", name: "GitHub", reason: "For repos." },
    { plugin_id: "mystery", name: "Mystery", reason: "" },
  ],
  setup_notes: ["Connect email."],
};

function previewOf(overrides: Partial<BotTemplatePreviewResult> = {}): BotTemplatePreviewResult {
  return {
    file: DIGEST,
    size: 256,
    template: {
      name: "Cart",
      description: "Keeps a shopping list.",
      guidelines: 1,
      starter_prompts: 1,
      skills: 1,
      skill_scripts: 1,
      plugins: 3,
      setup_notes: 1,
      soft_warnings: 0,
    },
    plugins: [
      {
        plugin_id: "office",
        name: "Office",
        reason: "For sheets.",
        state: "installed",
        installed_plugin: "pl-1",
        can_install: false,
      },
      {
        plugin_id: "github",
        name: "GitHub",
        reason: "For repos.",
        state: "available",
        installed_plugin: null,
        can_install: true,
      },
      {
        plugin_id: "mystery",
        name: "Mystery",
        reason: "",
        state: "unknown",
        installed_plugin: null,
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

function commandsWithPreview(preview: BotTemplatePreviewResult) {
  const calls: { name: string; args: unknown }[] = [];
  const command = vi.fn(async (name: string, args: unknown) => {
    calls.push({ name, args });
    if (name === "bot_template_preview") return preview;
    throw new Error(`unexpected command ${name}`);
  });
  return { commands: { command } as unknown as Commands, calls };
}

function stubUpload(digest = DIGEST) {
  const calls: { url: string; method: string; body?: unknown }[] = [];
  globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const method = init?.method ?? "GET";
    calls.push({ url, method, body: init?.body });
    if (url === "/api/bot-template/files" && method === "POST") {
      const body = init?.body as Uint8Array;
      return new Response(JSON.stringify({ file: digest, size: body.byteLength }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    throw new Error(`unexpected fetch ${method} ${url}`);
  }) as unknown as typeof fetch;
  return calls;
}

function stubUploadRefused(message: string) {
  const calls: { url: string; method: string }[] = [];
  globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const method = init?.method ?? "GET";
    calls.push({ url, method });
    if (url === "/api/bot-template/files" && method === "POST") {
      return new Response(JSON.stringify({ code: "invalid_argument", message }), {
        status: 400,
        headers: { "content-type": "application/json" },
      });
    }
    throw new Error(`unexpected fetch ${method} ${url}`);
  }) as unknown as typeof fetch;
  return calls;
}

const TEMPLATE_URL = "https://pages.example/t/token-1";

function stubTemplateFetch(digest = DIGEST) {
  const calls: { url: string; method: string }[] = [];
  globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const method = init?.method ?? "GET";
    calls.push({ url, method });
    if (method === "GET" && url === `/api/bot-template/files/${digest}`) {
      const bytes = new TextEncoder().encode(JSON.stringify(templateValue));
      return new Response(bytes as unknown as BodyInit, { status: 200 });
    }
    return new Response(JSON.stringify({ code: "not_found", message: "missing" }), {
      status: 404,
      headers: { "content-type": "application/json" },
    });
  }) as unknown as typeof fetch;
  return calls;
}

function commandsWithPreviewError(error: unknown) {
  const calls: { name: string; args: unknown }[] = [];
  const command = vi.fn(async (name: string, args: unknown) => {
    calls.push({ name, args });
    if (name === "bot_template_preview") throw error;
    throw new Error(`unexpected command ${name}`);
  });
  return { commands: { command } as unknown as Commands, calls };
}

function templateFile(): File {
  return new File([JSON.stringify(templateValue)], "cart.neha-bot", {
    type: "application/vnd.neha.bot-template+json",
  });
}

function pickTemplateFile(): void {
  click(segmented("From template"));
  const input = document.querySelector<HTMLInputElement>('input[name="bot_template_file"]');
  if (!input) throw new Error("no template file input");
  flush(() => fireEvent.change(input, { target: { files: [templateFile()] } }));
}

function openLinkPicker(): HTMLInputElement {
  click(segmented("From template"));
  click(segmented("Paste link"));
  const input = document.querySelector<HTMLInputElement>('input[name="bot_template_url"]');
  if (!input) throw new Error("no template URL input");
  return input;
}

function typeUrl(value: string): void {
  const input =
    document.querySelector<HTMLInputElement>('input[name="bot_template_url"]') ?? openLinkPicker();
  flush(() => fireEvent.input(input, { target: { value } }));
}

function checkLinkButton(): HTMLButtonElement {
  const button = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => known.textContent?.trim() === "Check link",
  );
  if (!button) throw new Error("no Check link button");
  return button;
}

async function checkLink(value: string): Promise<void> {
  typeUrl(value);
  click(checkLinkButton());
}

async function loadTemplate() {
  pickTemplateFile();
  await waitFor(() =>
    expect(document.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value).toBe(
      "Cart",
    ),
  );
}

beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  Reflect.deleteProperty(window, "nehaDesktop");
  globalThis.fetch = originalFetch;
});

describe("NewBotForm Computer choice", () => {
  it("lists the Space's default Local Computer only as the default choice", () => {
    const defaultLocal = computerOf({
      id: "p9",
      name: "This Mac",
      kind: "local",
      space: true,
    });
    renderForm([defaultLocal, localOne]);
    const select = computerSelect();
    const values = [...select.options].map((option) => option.value);
    expect(values).toEqual(["", "p1"]);
    expect(values.filter((value) => value === "p9")).toEqual([]);

    // Picking another owned Local Computer works and offers no per-Bot folder.
    flush(() => fireEvent.change(select, { target: { value: "p1" } }));
    expect(select.value).toBe("p1");
    expect(document.querySelector('input[name="bot_working_dir"]')).toBeNull();
    expect(document.querySelector('input[name="computer_workspace"]')).toBeNull();
  });
});

describe("NewBotForm offline Computer hint", () => {
  const offlineHintText = "An offline or unreachable Computer cannot take a new Bot yet.";

  it("renders the offline hint inside the Computer field and describes the select by it", () => {
    renderForm([computerOf({ id: "p1", name: "Laptop", online: false }), hostedDefault]);
    const select = computerSelect();
    const field = select.closest(".field");
    expect(field).not.toBeNull();
    const hint = field?.querySelector<HTMLElement>(".field__hint") ?? null;
    expect(hint?.textContent).toBe(offlineHintText);
    expect(hint?.id).toBeTruthy();
    expect(select.getAttribute("aria-describedby")).toBe(hint?.id);
    expect(document.getElementById(select.getAttribute("aria-describedby") ?? "")).toBe(hint);
  });

  it("associates the offline hint when a Computer goes offline and removes it when online", () => {
    const online = computerOf({ id: "p1", name: "Laptop", online: true });
    const offline = computerOf({ id: "p1", name: "Laptop", online: false });
    const [computers, setComputers] = createSignal<Computer[]>([hostedDefault]);
    renderForm(computers);
    expect(document.querySelector('select[name="bot_computer"]')).toBeNull();

    flush(() => setComputers([offline, hostedDefault]));
    const offlineSelect = computerSelect();
    const hint =
      offlineSelect.closest(".field")?.querySelector<HTMLElement>(".field__hint") ?? null;
    expect(hint?.textContent).toBe(offlineHintText);
    const hintId = hint?.id ?? "";
    expect(hintId).not.toBe("");
    expect(offlineSelect.getAttribute("aria-describedby")).toBe(hintId);

    flush(() => setComputers([online, hostedDefault]));
    const onlineSelect = computerSelect();
    expect(onlineSelect.hasAttribute("aria-describedby")).toBe(false);
    expect(onlineSelect.closest(".field")?.querySelector(".field__hint")).toBeNull();
    expect(document.getElementById(hintId)).toBeNull();
  });
});

describe("NewBotForm Personal Model note", () => {
  it("names the Personal Model a new Bot binds to when the Space has no default", () => {
    renderForm([hostedDefault], { defaultPersonalModelLabel: "Nova · Personal" });
    const note = document.querySelector<HTMLElement>(".create-bot__model-note");
    expect(note?.textContent).toBe(
      "Uses your Personal Model Nova · Personal (no Space default; you can change it later)",
    );
    expect(note?.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-cpu");
  });

  it("leaves the form unchanged when the Space has a default Model", () => {
    renderForm([hostedDefault]);
    expect(document.querySelector(".create-bot__model-note")).toBeNull();
  });
});

describe("NewBotForm From template", () => {
  it("uploads a .neha-bot file, previews it, and creates with the chosen options", async () => {
    const preview = previewOf({
      warnings: [
        {
          path: "instructions",
          severity: "soft_warning",
          rule: "email",
          snippet: "a***@example.com",
        },
      ],
    });
    const { commands, calls } = commandsWithPreview(preview);
    const uploads = stubUpload();
    const onCreateFromTemplate = vi.fn(async () => null);
    const onCreated = vi.fn();
    renderForm([localOne], { commands, onCreateFromTemplate, onCreated });

    expect(document.querySelector('input[name="bot_name"]')).not.toBeNull();
    expect(
      [...document.querySelectorAll(".segmented__item")].map((item) => item.textContent),
    ).toEqual(["Blank", "From template"]);
    click(segmented("From template"));
    expect(document.querySelector('input[name="bot_name"]')).toBeNull();
    expect(document.querySelector(".create-bot__template-drop")).not.toBeNull();

    await loadTemplate();
    expect(uploads).toHaveLength(1);
    expect(uploads[0]).toMatchObject({ url: "/api/bot-template/files", method: "POST" });
    expect(calls).toEqual([{ name: "bot_template_preview", args: { file: DIGEST } }]);

    const root = document.body;
    expect(root.querySelector(".bot-import-review__identity .bav")).not.toBeNull();
    expect(root.querySelector(".bot-import-review__description")?.textContent).toBe(
      "Keeps a shopping list.",
    );
    expect(root.querySelector('input[name="bot_template_description"]')).toBeNull();
    expect(root.textContent).toContain("Answer in Chinese.");
    expect(root.textContent).toContain("Prefer Taobao.");
    expect(root.textContent).toContain("Compare two headphones.");
    expect(root.textContent).toContain("Connect email.");
    expect(root.textContent).toContain("This template includes skill scripts.");
    expect(root.textContent).toContain("Not run on import");
    expect(root.querySelector(".bot-import-review__origin")?.textContent).toContain(
      "cart.neha-bot",
    );

    // The contents and script source are separate review folds, closed until read.
    const contents = root.querySelector<HTMLDetailsElement>(".bot-import-review__contents");
    const scriptFold = root.querySelector<HTMLDetailsElement>(".bot-import-review__scripts-fold");
    const pluginsFold = root.querySelector<HTMLDetailsElement>(".bot-import-review__plugins-fold");
    expect(contents?.open).toBe(false);
    expect(scriptFold?.open).toBe(false);
    expect(pluginsFold?.open).toBe(false);
    const details = root.querySelector<HTMLDetailsElement>(".bot-template-skill__details");
    expect(details?.open).toBe(false);
    expect(root.textContent).toContain("print('hello')");
    click(contents?.querySelector("summary") ?? null);
    await waitFor(() => expect(contents?.open).toBe(true));
    click(root.querySelector(".bot-template-skill__details summary"));
    await waitFor(() => expect(details?.open).toBe(true));
    click(scriptFold?.querySelector("summary") ?? null);
    await waitFor(() => expect(scriptFold?.open).toBe(true));
    expect(scriptFold?.querySelector(".bot-import-review__code")?.textContent).toBe(
      "print('hello')",
    );

    // Plugin states: installed enabled, available installable by an Admin,
    // unknown disabled; the installed plugin starts selected.
    const installed = root.querySelector<HTMLInputElement>('input[name="import_plugin_office"]');
    const available = root.querySelector<HTMLInputElement>('input[name="import_plugin_github"]');
    const unknown = root.querySelector<HTMLInputElement>('input[name="import_plugin_mystery"]');
    expect(installed?.checked).toBe(true);
    expect(available?.checked).toBe(false);
    expect(available?.disabled).toBe(false);
    expect(unknown?.disabled).toBe(true);
    expect(root.textContent).toContain("Installed");
    expect(root.textContent).toContain("Available to install");
    expect(root.textContent).toContain("Not available");
    expect(root.textContent).toContain("Choosing an available plugin installs it");

    // A soft warning keeps Create disabled until confirmed.
    expect(root.textContent).toContain("a***@example.com");
    expect(confirmButton().disabled).toBe(true);

    flush(() =>
      fireEvent.input(root.querySelector('input[name="bot_template_name"]') as HTMLInputElement, {
        target: { value: "Cart Copy" },
      }),
    );
    click(available);
    click(installed);
    flush(() =>
      fireEvent.change(root.querySelector('select[name="bot_computer"]') as HTMLSelectElement, {
        target: { value: "p1" },
      }),
    );
    click(root.querySelector('input[name="template_confirm"]'));
    await waitFor(() => expect(confirmButton().disabled).toBe(false));

    click(confirmButton());
    await waitFor(() =>
      expect(onCreateFromTemplate).toHaveBeenCalledWith(DIGEST, "Cart Copy", "p1", ["github"]),
    );
    expect(onCreated).toHaveBeenCalled();
  });

  it("keeps the receipt name input focused while typing sequentially", async () => {
    const preview = previewOf();
    const { commands } = commandsWithPreview(preview);
    stubUpload();
    renderForm([localOne], { commands, onCreateFromTemplate: async () => null });
    await loadTemplate();
    const input = document.querySelector<HTMLInputElement>('input[name="bot_template_name"]');
    if (!input) throw new Error("no template name input");
    input.focus();
    for (const value of ["C", "Ca", "Car", "Cart", "Cart Copy"]) {
      flush(() => fireEvent.input(input, { target: { value } }));
      expect(document.activeElement).toBe(input);
      expect(input.value).toBe(value);
      expect(document.querySelector('input[name="bot_template_name"]')).toBe(input);
    }
  });

  it("accepts a dropped .neha-bot file and shows the member plugin hint", async () => {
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
        {
          plugin_id: "github",
          name: "GitHub",
          reason: "For repos.",
          state: "available",
          installed_plugin: null,
          can_install: false,
        },
        {
          plugin_id: "office-off",
          name: "Office",
          reason: "For sheets.",
          state: "available",
          installed_plugin: "pl-off",
          can_install: false,
        },
      ],
      can_install_plugins: false,
      skills_instructions_only: true,
    });
    const { commands } = commandsWithPreview(preview);
    stubUpload();
    renderForm([localOne], { commands, onCreateFromTemplate: async () => null });

    click(segmented("From template"));
    const drop = document.querySelector(".create-bot__template-drop");
    if (!drop) throw new Error("no template drop area");
    flush(() => fireEvent.drop(drop, { dataTransfer: { files: [templateFile()] } }));
    await waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value,
      ).toBe("Cart"),
    );
    const root = document.body;
    expect(root.textContent).toContain(
      "A Space Admin needs to install this plugin. You can still create the Bot.",
    );
    expect(root.textContent).toContain(
      "Some plugins are not installed in this Space. Ask a Space Admin to install them; you can still create the Bot.",
    );
    expect(root.textContent).toContain(
      "This Space keeps Skills as instructions only, so script source stays as text.",
    );
    expect(
      root.querySelector<HTMLInputElement>('input[name="import_plugin_github"]')?.disabled,
    ).toBe(true);
    expect(
      root.querySelector<HTMLInputElement>('input[name="import_plugin_office"]')?.checked,
    ).toBe(true);
    expect(root.querySelector('input[name="import_plugin_office-off"]')).toBeNull();
    expect(root.textContent).toContain("Installed, disabled");
    expect(root.textContent).toContain(
      "This plugin is installed in this Space but is turned off. A Space Admin needs to enable it before the new Bot can use it.",
    );
    expect(root.textContent).toContain("Some plugins are not installed in this Space");
    // No soft warning: Create is ready without any confirmation.
    expect(confirmButton().disabled).toBe(false);
  });

  it("creates with an explicit empty plugin selection when all plugins are unchecked", async () => {
    const preview = previewOf();
    const { commands } = commandsWithPreview(preview);
    stubUpload();
    const onCreateFromTemplate = vi.fn(async () => null);
    renderForm([localOne], { commands, onCreateFromTemplate });
    await loadTemplate();

    const installed = document.querySelector<HTMLInputElement>(
      'input[name="import_plugin_office"]',
    );
    expect(installed?.checked).toBe(true);
    click(installed);
    expect(
      document.querySelector<HTMLInputElement>('input[name="import_plugin_office"]')?.checked,
    ).toBe(false);
    expect(confirmButton().disabled).toBe(false);

    click(confirmButton());
    await waitFor(() =>
      expect(onCreateFromTemplate).toHaveBeenCalledWith(DIGEST, "Cart", undefined, []),
    );
  });

  it("hides raw template content and disables Create when the preview reports a hard block", async () => {
    const preview = previewOf({
      hard_blocked: true,
      warnings: [
        {
          path: "skills[0].scripts[0].content",
          severity: "hard_block",
          rule: "api_key",
          snippet: "sk-[redacted]",
        },
      ],
    });
    const { commands } = commandsWithPreview(preview);
    stubUpload();
    renderForm([localOne], { commands });
    pickTemplateFile();
    await waitFor(() =>
      expect(document.querySelector("[data-template-hard-warnings]")?.textContent).toContain(
        "Credentials found",
      ),
    );

    const root = document.body;
    expect(root.textContent).toContain("This template contains credentials");
    expect(root.textContent).toContain("skills[0].scripts[0].content");
    expect(root.textContent).toContain("sk-[redacted]");
    expect(root.textContent).toContain(
      "This template contains credentials, so it cannot be imported. Choose another file.",
    );
    expect(root.querySelector(".bot-import-review__origin")?.textContent).toContain(
      "cart.neha-bot",
    );
    expect(root.querySelector('button[aria-label="Replace file"]')).not.toBeNull();
    // No raw template-derived field renders for a blocked preview.
    expect(root.textContent).not.toContain("Answer in Chinese.");
    expect(root.textContent).not.toContain("Keeps a shopping list.");
    expect(root.textContent).not.toContain("Prefer Taobao.");
    expect(root.textContent).not.toContain("Compare two headphones.");
    expect(root.textContent).not.toContain("Connect email.");
    expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
    expect(document.querySelector('input[name="bot_template_description"]')).toBeNull();
    expect(document.querySelector('input[name="import_plugin_office"]')).toBeNull();
    expect(document.querySelector('input[name="template_confirm"]')).toBeNull();
    expect(confirmButton().disabled).toBe(true);
  });

  it("shows the server refusal and renders no template content when the upload rejects", async () => {
    const { commands, calls } = commandsWithPreview(previewOf());
    const uploads = stubUploadRefused("the template carries credentials at instructions");
    renderForm([localOne], { commands });
    pickTemplateFile();
    await waitFor(() =>
      expect(document.querySelector("[data-template-error]")?.textContent).toBe(
        "the template carries credentials at instructions",
      ),
    );
    expect(calls).toEqual([]);
    expect(uploads).toHaveLength(1);
    const root = document.body;
    expect(root.textContent).not.toContain("Answer in Chinese.");
    expect(root.textContent).not.toContain("Keeps a shopping list.");
    expect(root.textContent).not.toContain("Compare two headphones.");
    expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
    expect(document.querySelector('input[name="import_plugin_office"]')).toBeNull();
    expect(confirmButton().disabled).toBe(true);
  });

  it("refuses a file that is not a .neha-bot without uploading it", async () => {
    const { commands } = commandsWithPreview(previewOf());
    const uploads = stubUpload();
    renderForm([localOne], { commands });
    click(segmented("From template"));
    const input = document.querySelector<HTMLInputElement>('input[name="bot_template_file"]');
    if (!input) throw new Error("no template file input");
    flush(() =>
      fireEvent.change(input, {
        target: { files: [new File(["notes"], "notes.txt", { type: "text/plain" })] },
      }),
    );
    await waitFor(() =>
      expect(document.querySelector("[data-template-error]")?.textContent).toBe(
        "Choose a .neha-bot file.",
      ),
    );
    expect(uploads).toEqual([]);
  });

  it("fails closed when the preview names another digest", async () => {
    const preview = previewOf({ file: "f".repeat(64) });
    const { commands, calls } = commandsWithPreview(preview);
    const uploads = stubUpload();
    renderForm([localOne], { commands, onCreateFromTemplate: async () => null });
    pickTemplateFile();
    await waitFor(() =>
      expect(document.querySelector("[data-template-error]")?.textContent).toBe(
        "The template could not be checked.",
      ),
    );
    expect(uploads).toHaveLength(1);
    expect(calls).toEqual([{ name: "bot_template_preview", args: { file: DIGEST } }]);
    const root = document.body;
    expect(root.querySelector(".bot-import-review")).toBeNull();
    expect(root.querySelector('input[name="bot_template_name"]')).toBeNull();
    expect(root.textContent).not.toContain("Answer in Chinese.");
    expect(confirmButton().disabled).toBe(true);
  });

  it("keeps soft consent required after any field change and when replacing the file", async () => {
    const first = "a".repeat(64);
    const second = "b".repeat(64);
    const warning = {
      path: "instructions",
      severity: "soft_warning" as const,
      rule: "email" as const,
      snippet: "a***@example.com",
    };
    let uploads = 0;
    globalThis.fetch = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      if (url === "/api/bot-template/files" && init?.method === "POST") {
        const digest = uploads === 0 ? first : second;
        uploads += 1;
        return new Response(JSON.stringify({ file: digest, size: 256 }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      throw new Error(`unexpected fetch ${url}`);
    }) as unknown as typeof fetch;
    const previewCalls: string[] = [];
    const commands = {
      command: vi.fn(async (name: string, args: { file: string }) => {
        if (name !== "bot_template_preview") throw new Error(`unexpected command ${name}`);
        previewCalls.push(args.file);
        return previewOf({ file: args.file, warnings: [warning] });
      }),
    } as unknown as Commands;
    const onCreateFromTemplate = vi.fn(async () => null);
    renderForm([localOne], { commands, onCreateFromTemplate });
    flush(() => fireEvent.change(computerSelect(), { target: { value: "p1" } }));
    pickTemplateFile();
    await waitFor(() => expect(previewCalls).toEqual([first]));
    expect(computerSelect().value).toBe("");
    const root = document.body;
    const confirm = () => root.querySelector<HTMLInputElement>('input[name="template_confirm"]');
    expect(confirm()?.checked).toBe(false);
    expect(confirmButton().disabled).toBe(true);

    click(confirm());
    await waitFor(() => expect(confirmButton().disabled).toBe(false));
    flush(() =>
      fireEvent.input(root.querySelector('input[name="bot_template_name"]') as HTMLInputElement, {
        target: { value: "Cart Copy" },
      }),
    );
    expect(confirm()?.checked).toBe(false);
    expect(confirmButton().disabled).toBe(true);

    click(confirm());
    click(root.querySelector('input[name="import_plugin_office"]'));
    expect(confirm()?.checked).toBe(false);
    expect(confirmButton().disabled).toBe(true);

    click(confirm());
    flush(() =>
      fireEvent.change(root.querySelector('select[name="bot_computer"]') as HTMLSelectElement, {
        target: { value: "p1" },
      }),
    );
    expect(confirm()?.checked).toBe(false);
    expect(confirmButton().disabled).toBe(true);

    // Replace opens the file picker; choosing a second file previews it fresh
    // and never carries the first file's consent.
    const pick = vi.spyOn(HTMLInputElement.prototype, "click").mockImplementation(() => {});
    click(root.querySelector('button[aria-label="Replace file"]'));
    expect(pick).toHaveBeenCalled();
    pick.mockRestore();
    click(confirm());
    const replacement = new File(
      [JSON.stringify({ ...templateValue, name: "Second" })],
      "second.neha-bot",
      {
        type: "application/vnd.neha.bot-template+json",
      },
    );
    const input = root.querySelector<HTMLInputElement>('input[name="bot_template_file"]');
    if (!input) throw new Error("no template file input");
    flush(() => fireEvent.change(input, { target: { files: [replacement] } }));
    await waitFor(() =>
      expect(root.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value).toBe(
        "Second",
      ),
    );
    expect(previewCalls).toEqual([first, second]);
    expect(computerSelect().value).toBe("");
    click(segmented("Blank"));
    expect(computerSelect().value).toBe("p1");
    click(segmented("From template"));
    expect(computerSelect().value).toBe("");
    expect(root.querySelector(".bot-import-review__origin")?.textContent).toContain(
      "second.neha-bot",
    );
    expect(confirm()?.checked).toBe(false);
    expect(confirmButton().disabled).toBe(true);
    expect(root.textContent).not.toContain("Cart");
  });
});

describe("NewBotForm From template link", () => {
  const softWarnings = [
    {
      path: "instructions",
      severity: "soft_warning" as const,
      rule: "email" as const,
      snippet: "a***@example.com",
    },
  ];

  it("previews a public template link and creates from its file digest after confirming warnings", async () => {
    const preview = previewOf({ warnings: softWarnings });
    const { commands, calls } = commandsWithPreview(preview);
    const fetches = stubTemplateFetch();
    const onCreateFromTemplate = vi.fn(async () => null);
    const onCreated = vi.fn();
    renderForm([localOne], { commands, onCreateFromTemplate, onCreated });

    typeUrl(TEMPLATE_URL);
    const input = document.querySelector<HTMLInputElement>('input[name="bot_template_url"]');
    flush(() => fireEvent.keyDown(input as HTMLInputElement, { key: "Enter" }));
    await waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value,
      ).toBe("Cart"),
    );
    expect(calls).toEqual([{ name: "bot_template_preview", args: { url: TEMPLATE_URL } }]);
    expect(fetches).toEqual([{ url: `/api/bot-template/files/${DIGEST}`, method: "GET" }]);

    const root = document.body;
    expect(root.querySelector(".bot-import-review__description")?.textContent).toBe(
      "Keeps a shopping list.",
    );
    expect(root.textContent).toContain("Answer in Chinese.");
    expect(root.textContent).toContain("Prefer Taobao.");
    expect(root.textContent).toContain("Compare two headphones.");
    expect(root.textContent).toContain("Connect email.");
    expect(root.textContent).toContain("This template includes skill scripts.");
    expect(root.textContent).toContain("a***@example.com");
    expect(confirmButton().disabled).toBe(true);

    const installed = root.querySelector<HTMLInputElement>('input[name="import_plugin_office"]');
    const available = root.querySelector<HTMLInputElement>('input[name="import_plugin_github"]');
    expect(installed?.checked).toBe(true);
    expect(available?.checked).toBe(false);
    flush(() =>
      fireEvent.input(root.querySelector('input[name="bot_template_name"]') as HTMLInputElement, {
        target: { value: "Cart Copy" },
      }),
    );
    click(available);
    click(installed);
    click(root.querySelector('input[name="template_confirm"]'));
    await waitFor(() => expect(confirmButton().disabled).toBe(false));

    click(confirmButton());
    await waitFor(() =>
      expect(onCreateFromTemplate).toHaveBeenCalledWith(DIGEST, "Cart Copy", undefined, ["github"]),
    );
    expect(onCreated).toHaveBeenCalled();
  });

  it("does not fetch or render a hard-blocked link preview", async () => {
    const preview = previewOf({
      hard_blocked: true,
      warnings: [
        {
          path: "skills[0].scripts[0].content",
          severity: "hard_block",
          rule: "api_key",
          snippet: "sk-[redacted]",
        },
      ],
    });
    const { commands } = commandsWithPreview(preview);
    const fetches = stubTemplateFetch();
    renderForm([localOne], { commands });
    typeUrl(TEMPLATE_URL);
    click(checkLinkButton());
    await waitFor(() =>
      expect(document.querySelector("[data-template-hard-warnings]")?.textContent).toContain(
        "Credentials found",
      ),
    );

    const root = document.body;
    expect(fetches).toEqual([]);
    expect(root.textContent).toContain("This template contains credentials");
    expect(root.textContent).toContain("skills[0].scripts[0].content");
    expect(root.textContent).toContain("sk-[redacted]");
    expect(root.textContent).not.toContain("Answer in Chinese.");
    expect(root.textContent).not.toContain("Keeps a shopping list.");
    expect(root.textContent).not.toContain("Prefer Taobao.");
    expect(root.textContent).not.toContain("Compare two headphones.");
    expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
    expect(document.querySelector('input[name="bot_template_description"]')).toBeNull();
    expect(document.querySelector('input[name="import_plugin_office"]')).toBeNull();
    expect(document.querySelector('input[name="template_confirm"]')).toBeNull();
    expect(confirmButton().disabled).toBe(true);
    expect(document.querySelector<HTMLInputElement>('input[name="bot_template_url"]')?.value).toBe(
      TEMPLATE_URL,
    );
  });

  it("maps a gone link and every other fetch failure, keeping the link for correction", async () => {
    const cases = [
      {
        error: new ApiError(404, "not_found", "This template link is no longer available."),
        expected: "This template link is no longer available.",
      },
      {
        error: new ApiError(400, "invalid_argument", "upstream refused"),
        expected:
          "This link cannot be fetched from this Space. Open it in a browser, download the .neha-bot file, and upload it here instead.",
      },
    ];
    for (const entry of cases) {
      const { commands, calls } = commandsWithPreviewError(entry.error);
      const fetches = stubTemplateFetch();
      renderForm([localOne], { commands });
      typeUrl(TEMPLATE_URL);
      click(checkLinkButton());
      await waitFor(() =>
        expect(document.querySelector("[data-template-error]")?.textContent).toBe(entry.expected),
      );
      expect(calls).toEqual([{ name: "bot_template_preview", args: { url: TEMPLATE_URL } }]);
      expect(fetches).toEqual([]);
      expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
      expect(
        document.querySelector<HTMLInputElement>('input[name="bot_template_url"]')?.value,
      ).toBe(TEMPLATE_URL);
      expect(confirmButton().disabled).toBe(true);
      cleanup();
      document.body.replaceChildren();
    }
  });

  it("shows the Space's sanitized refusal for a link whose template is invalid", async () => {
    const messages = [
      "the template carries credentials at guidelines[0]",
      "the template is not valid: name is required",
    ];
    for (const message of messages) {
      const { commands } = commandsWithPreviewError(new ApiError(400, "invalid_argument", message));
      stubTemplateFetch();
      renderForm([localOne], { commands });
      typeUrl(TEMPLATE_URL);
      click(checkLinkButton());
      await waitFor(() =>
        expect(document.querySelector("[data-template-error]")?.textContent).toBe(message),
      );
      expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
      expect(document.querySelector('input[name="import_plugin_office"]')).toBeNull();
      expect(confirmButton().disabled).toBe(true);
      cleanup();
      document.body.replaceChildren();
    }
  });

  it("shows an inline hint for an empty or non-https link without a request", async () => {
    const { commands, calls } = commandsWithPreview(previewOf());
    const fetches = stubTemplateFetch();
    renderForm([localOne], { commands });
    typeUrl("");
    click(checkLinkButton());
    await waitFor(() =>
      expect(document.querySelector("[data-template-error]")?.textContent).toBe(
        "Paste a public template link first.",
      ),
    );
    expect(calls).toEqual([]);
    expect(fetches).toEqual([]);

    typeUrl("http://pages.example/t/token-1");
    expect(document.querySelector("[data-template-error]")).toBeNull();
    click(checkLinkButton());
    await waitFor(() =>
      expect(document.querySelector("[data-template-error]")?.textContent).toBe(
        "Enter a public template link that starts with https://.",
      ),
    );
    expect(calls).toEqual([]);
    expect(fetches).toEqual([]);
    expect(confirmButton().disabled).toBe(true);
  });

  it("checks a pasted public template link automatically without clicking Check link", async () => {
    const { commands, calls } = commandsWithPreview(previewOf());
    stubTemplateFetch();
    renderForm([localOne], { commands });
    click(segmented("From template"));
    click(segmented("Paste link"));
    const input = document.querySelector<HTMLInputElement>('input[name="bot_template_url"]');
    if (!input) throw new Error("missing url input");
    fireEvent.paste(input, {
      clipboardData: {
        getData: () => `  ${TEMPLATE_URL}  `,
      },
    });
    await waitFor(() =>
      expect(calls).toEqual([{ name: "bot_template_preview", args: { url: TEMPLATE_URL } }]),
    );
    await waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value,
      ).toBe("Cart"),
    );
    expect(input.value).toBe(TEMPLATE_URL);
  });

  it("does not auto-check pasted text that is not a single public template URL", async () => {
    const { commands, calls } = commandsWithPreview(previewOf());
    stubTemplateFetch();
    renderForm([localOne], { commands });
    click(segmented("From template"));
    click(segmented("Paste link"));
    const input = document.querySelector<HTMLInputElement>('input[name="bot_template_url"]');
    if (!input) throw new Error("missing url input");
    for (const candidate of [
      "http://pages.example/t/token-1",
      "https://pages.example/p/page-1",
      "https://pages.example/t/",
      `${TEMPLATE_URL} check this out`,
    ]) {
      fireEvent.paste(input, {
        clipboardData: {
          getData: () => candidate,
        },
      });
    }
    await Promise.resolve();
    expect(calls).toEqual([]);
  });

  it("accepts a loopback http link for a local Hosted verification", async () => {
    const loopback = "http://127.0.0.1:38128/t/token-1";
    const { commands, calls } = commandsWithPreview(previewOf());
    const fetches = stubTemplateFetch();
    renderForm([localOne], { commands });
    typeUrl(loopback);
    click(checkLinkButton());
    await waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value,
      ).toBe("Cart"),
    );
    expect(calls).toEqual([{ name: "bot_template_preview", args: { url: loopback } }]);
    expect(fetches).toEqual([{ url: `/api/bot-template/files/${DIGEST}`, method: "GET" }]);
  });

  it("clears the old file preview, confirmation, and error when switching source", async () => {
    const preview = previewOf({ warnings: softWarnings });
    const { commands } = commandsWithPreview(preview);
    stubUpload();
    renderForm([localOne], { commands });
    await loadTemplate();
    expect(document.querySelector('input[name="template_confirm"]')).not.toBeNull();

    click(segmented("Paste link"));
    expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
    expect(document.querySelector('input[name="template_confirm"]')).toBeNull();
    expect(document.querySelector('input[name="bot_template_file"]')).toBeNull();
    expect(document.querySelector("[data-template-error]")).toBeNull();

    typeUrl("http://pages.example/t/token-1");
    click(checkLinkButton());
    await waitFor(() =>
      expect(document.querySelector("[data-template-error]")?.textContent).toBe(
        "Enter a public template link that starts with https://.",
      ),
    );
    click(segmented("Upload file"));
    expect(document.querySelector("[data-template-error]")).toBeNull();
    expect(document.querySelector('input[name="bot_template_file"]')).not.toBeNull();
    expect(document.querySelector('input[name="bot_template_url"]')).toBeNull();
    expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
  });

  it("clears a loaded link preview and its confirmation when the link text changes", async () => {
    const preview = previewOf({ warnings: softWarnings });
    const { commands, calls } = commandsWithPreview(preview);
    stubTemplateFetch();
    renderForm([localOne], { commands });
    typeUrl(TEMPLATE_URL);
    click(checkLinkButton());
    await waitFor(() =>
      expect(document.querySelector('input[name="bot_template_name"]')).not.toBeNull(),
    );
    expect(document.querySelector('input[name="template_confirm"]')).not.toBeNull();

    typeUrl(`${TEMPLATE_URL}?edited=1`);
    expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
    expect(document.querySelector('input[name="template_confirm"]')).toBeNull();
    expect(document.querySelector("[data-template-error]")).toBeNull();
    expect(calls).toHaveLength(1);
  });
});
