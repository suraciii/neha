import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { BotTemplatePreviewResult } from "@/pages/chat";
import type { BotPicture, Commands, Computer } from "@/shared/api";
import { ApiError } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import NewBotForm from "./NewBotForm";
import NewBotTemplateForm from "./NewBotTemplateForm";

function computerOf(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "p1",
    owner: "u1",
    kind: "local",
    online: true,
    working_dir: "/work",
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
    onCreate?: (
      name: string,
      computer?: string,
      picture?: BotPicture,
      instructions?: string,
      description?: string,
    ) => Promise<string | null>;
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
      onCreate={options.onCreate ?? (async () => null)}
      onCreateFromTemplate={options.onCreateFromTemplate}
      onCancel={() => {}}
      onCreated={options.onCreated ?? (() => {})}
    />
  ));
}

// The template dialog is its own surface: it replaces the blank New Bot form
// and hands control back through onBack.
function renderTemplateForm(
  computers: Computer[],
  options: {
    commands?: Commands;
    onCreateFromTemplate?: (
      file: string,
      name: string,
      computer?: string,
      plugins?: string[],
    ) => Promise<string | null>;
    onBack?: () => void;
    onCreated?: () => void;
  } = {},
) {
  const commands =
    "commands" in options
      ? options.commands
      : ({ command: vi.fn(async () => ({})) } as unknown as Commands);
  const onBack = options.onBack ?? vi.fn();
  const onCreated = options.onCreated ?? vi.fn();
  render(() => (
    <NewBotTemplateForm
      computers={computers}
      commands={commands}
      onCreateFromTemplate={options.onCreateFromTemplate}
      onBack={onBack}
      onCreated={onCreated}
    />
  ));
  return { onBack, onCreated };
}

function computerSelect(): HTMLSelectElement {
  const select = document.querySelector<HTMLSelectElement>('select[name="bot_computer"]');
  if (!select) throw new Error("no Computer select");
  return select;
}

// The blank form names its Computer in a row that opens a menu; the template
// review keeps its own native select.
function computerRow(): HTMLButtonElement {
  const row = document.querySelector<HTMLButtonElement>('button[name="bot_computer"]');
  if (!row) throw new Error("no Computer row");
  return row;
}

function computerChoices(): HTMLButtonElement[] {
  return [
    ...document.querySelectorAll<HTMLButtonElement>(
      ".create-bot__computer-menu [role='menuitemradio']",
    ),
  ];
}

function chooseComputer(label: string): void {
  if (computerChoices().length === 0) click(computerRow());
  const choice = computerChoices().find((one) => one.textContent?.includes(label));
  if (!choice) throw new Error(`no Computer choice ${label}`);
  click(choice);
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

function sourceChoice(kind: "file" | "url"): HTMLButtonElement {
  const choice = document.querySelector<HTMLButtonElement>(`[data-template-source="${kind}"]`);
  if (!choice) throw new Error(`no ${kind} template source`);
  return choice;
}

function backButton(): HTMLButtonElement {
  const button = document.querySelector<HTMLButtonElement>(".new-bot-template__back");
  if (!button) throw new Error("no template Back button");
  return button;
}

function closeButton(): HTMLButtonElement {
  const button = document.querySelector<HTMLButtonElement>(".roster-create .dialog__close");
  if (!button) throw new Error("no dialog Close button");
  return button;
}

function dialogTitle(): string {
  return document.querySelector(".roster-create .dialog__title")?.textContent?.trim() ?? "";
}

function reviewReadout(label: string): string {
  const section = [...document.querySelectorAll<HTMLElement>(".bot-import-review__readout")].find(
    (one) => one.querySelector(".bot-import-review__readout-label")?.textContent?.trim() === label,
  );
  return section?.querySelector(".bot-import-review__readout-text")?.textContent ?? "";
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
  click(sourceChoice("file"));
  const input = document.querySelector<HTMLInputElement>('input[name="bot_template_file"]');
  if (!input) throw new Error("no template file input");
  flush(() => fireEvent.change(input, { target: { files: [templateFile()] } }));
}

function openLinkPicker(): HTMLInputElement {
  click(sourceChoice("url"));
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
    click(computerRow());
    const labels = computerChoices().map((choice) => choice.textContent?.trim());
    expect(labels).toEqual(["Default Computer", "Laptop · Local Computer"]);
    expect(labels).not.toContain("This Mac");

    // Picking another owned Local Computer works and offers no per-Bot folder.
    chooseComputer("Laptop");
    expect(computerRow().textContent).toContain("Laptop");
    expect(document.querySelector('input[name="bot_working_dir"]')).toBeNull();
    expect(document.querySelector('input[name="computer_workspace"]')).toBeNull();
  });
});

describe("NewBotForm offline Computer hint", () => {
  const offlineHintText = "An offline or unreachable Computer cannot take a new Bot yet.";

  it("renders the offline hint inside the Computer field and describes the select by it", () => {
    renderForm([computerOf({ id: "p1", name: "Laptop", online: false }), hostedDefault]);
    const row = computerRow();
    const hint = document.querySelector<HTMLElement>(".create-bot__hint");
    expect(hint?.textContent).toBe(offlineHintText);
    expect(hint?.id).toBeTruthy();
    expect(row.getAttribute("aria-describedby")).toBe(hint?.id);
    expect(document.getElementById(row.getAttribute("aria-describedby") ?? "")).toBe(hint);
  });

  it("associates the offline hint when a Computer goes offline and removes it when online", () => {
    const online = computerOf({ id: "p1", name: "Laptop", online: true });
    const offline = computerOf({ id: "p1", name: "Laptop", online: false });
    const [computers, setComputers] = createSignal<Computer[]>([hostedDefault]);
    renderForm(computers);
    expect(document.querySelector('button[name="bot_computer"]')).toBeNull();

    flush(() => setComputers([offline, hostedDefault]));
    const offlineRow = computerRow();
    const hint = document.querySelector<HTMLElement>(".create-bot__hint");
    expect(hint?.textContent).toBe(offlineHintText);
    const hintId = hint?.id ?? "";
    expect(hintId).not.toBe("");
    expect(offlineRow.getAttribute("aria-describedby")).toBe(hintId);

    flush(() => setComputers([online, hostedDefault]));
    const onlineRow = computerRow();
    expect(onlineRow.hasAttribute("aria-describedby")).toBe(false);
    expect(document.querySelector(".create-bot__hint")).toBeNull();
    expect(document.getElementById(hintId)).toBeNull();
  });
});

describe("NewBotForm Personal Model note", () => {
  it("names the Personal Model a new Bot binds to when the Space has no default", () => {
    renderForm([hostedDefault], { defaultPersonalModelLabel: "Nova · Personal" });
    const body = document.querySelector(".roster-create")?.textContent ?? "";
    expect(body).toContain("this Bot uses your Personal Model Nova · Personal");
  });

  it("leaves the form unchanged when the Space has a default Model", () => {
    renderForm([hostedDefault]);
    const body = document.querySelector(".roster-create")?.textContent ?? "";
    expect(body).not.toContain("Personal Model");
  });
});

describe("NewBotForm picture draft", () => {
  function doneButton(): HTMLButtonElement {
    const found = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
      (known) => (known.getAttribute("aria-label") ?? known.textContent?.trim()) === "Done",
    );
    if (!found) throw new Error("no Done button");
    return found;
  }

  function picturePreview(): HTMLElement | null {
    return document.querySelector<HTMLElement>("[data-newbot-picture] div");
  }

  it("keeps a hand-picked colour across name edits and cancels a later change on Escape", async () => {
    const onCreate = vi.fn(async () => null);
    renderForm([localOne], { onCreate });
    const name = document.querySelector<HTMLInputElement>('input[name="bot_name"]');
    if (!name) throw new Error("no Bot name field");
    flush(() => fireEvent.input(name, { target: { value: "Kite" } }));

    click(document.querySelector<HTMLButtonElement>("[data-newbot-picture]"));
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
    click(document.querySelector('[data-avatar-series="cat_ears"]'));
    await waitFor(() => expect(document.querySelector('[data-cat-option="wink"]')).toBeTruthy());
    click(document.querySelector('[data-cat-option="wink"]'));
    click(document.querySelector('[data-trait="colour"]'));
    click(document.querySelector('[data-colour-swatch="green"]'));
    click(doneButton());

    await waitFor(() =>
      expect(picturePreview()?.querySelector("svg")?.getAttribute("data-cat-id")).toBe("wink"),
    );
    expect(picturePreview()?.classList.contains("bav-c--green")).toBe(true);

    // A later name edit keeps the colour the User picked instead of deriving
    // a new one from the name.
    const renamed = document.querySelector<HTMLInputElement>('input[name="bot_name"]');
    if (!renamed) throw new Error("no renamed Bot field");
    flush(() => fireEvent.input(renamed, { target: { value: "Nova" } }));
    expect(picturePreview()?.classList.contains("bav-c--green")).toBe(true);

    // Reopening keeps the per-style draft; switching series and pressing
    // Escape rolls back to the last confirmed picture.
    click(document.querySelector<HTMLButtonElement>("[data-newbot-picture]"));
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
    expect(document.querySelector('[data-trait="colour"]')?.getAttribute("aria-pressed")).toBe(
      "true",
    );
    click(document.querySelector('[data-avatar-series="vermilion"]'));
    flush(() => closeShortcutLayer());
    await waitFor(() => expect(document.querySelector('input[name="bot_name"]')).toBeTruthy());
    expect(picturePreview()?.classList.contains("bav-c--green")).toBe(true);
    expect(picturePreview()?.querySelector("svg")?.getAttribute("data-cat-id")).toBe("wink");

    click(confirmButton());
    await waitFor(() => expect(onCreate).toHaveBeenCalledTimes(1));
    expect(onCreate).toHaveBeenCalledWith(
      "Nova",
      undefined,
      {
        engine: "cat_ears",
        cat: "wink",
        colour: "green",
      },
      undefined,
      undefined,
    );
  });

  it("derives an untouched colour from a later name and keeps the look when a second visit picks a colour", async () => {
    const onCreate = vi.fn(async () => null);
    renderForm([localOne], { onCreate });
    click(document.querySelector<HTMLButtonElement>("[data-newbot-picture]"));
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
    click(document.querySelector('[data-avatar-series="cat_ears"]'));
    await waitFor(() => expect(document.querySelector('[data-cat-option="hello"]')).toBeTruthy());
    click(document.querySelector('[data-cat-option="hello"]'));
    click(doneButton());

    await waitFor(() =>
      expect(picturePreview()?.querySelector("svg")?.getAttribute("data-cat-id")).toBe("hello"),
    );
    const name = document.querySelector<HTMLInputElement>('input[name="bot_name"]');
    if (!name) throw new Error("no Bot name field");
    flush(() => fireEvent.input(name, { target: { value: "Nova" } }));
    expect(picturePreview()?.classList.contains("bav-c--gray")).toBe(true);
    expect(picturePreview()?.querySelector("svg")?.getAttribute("data-cat-id")).toBe("hello");

    click(document.querySelector<HTMLButtonElement>("[data-newbot-picture]"));
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
    click(document.querySelector('[data-trait="colour"]'));
    click(document.querySelector('[data-colour-swatch="green"]'));
    click(doneButton());
    await waitFor(() => expect(picturePreview()?.classList.contains("bav-c--green")).toBe(true));
    expect(picturePreview()?.querySelector("svg")?.getAttribute("data-cat-id")).toBe("hello");

    click(confirmButton());
    await waitFor(() => expect(onCreate).toHaveBeenCalledTimes(1));
    expect(onCreate).toHaveBeenCalledWith(
      "Nova",
      undefined,
      { engine: "cat_ears", cat: "hello", colour: "green" },
      undefined,
      undefined,
    );
  });
});

describe("NewBotTemplateForm source page", () => {
  it("offers a file and a link as two clear choices and Back returns to the blank form", () => {
    const { onBack } = renderTemplateForm([localOne]);
    expect(dialogTitle()).toBe("Create from template");
    const choices = [...document.querySelectorAll<HTMLButtonElement>(".new-bot-template__choice")];
    expect(choices.map((choice) => choice.dataset.templateSource)).toEqual(["file", "url"]);
    expect(document.body.textContent).toContain("Import from file");
    expect(document.body.textContent).toContain("Choose a .neha-bot file");
    expect(document.body.textContent).toContain("Paste link");
    expect(document.body.textContent).toContain("Use a template link someone shared");
    // The source page carries no Create action and no template field.
    expect(document.querySelector(".roster-create__foot .btn--primary")).toBeNull();
    expect(document.querySelector('input[name="bot_template_file"]')).not.toBeNull();
    expect(document.querySelector('input[name="bot_template_url"]')).toBeNull();

    click(backButton());
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it("returns to the blank form from the corner Close and Escape, never opening the template", () => {
    const { onBack } = renderTemplateForm([localOne]);
    click(closeButton());
    expect(onBack).toHaveBeenCalledTimes(1);

    cleanup();
    document.body.replaceChildren();
    const second = renderTemplateForm([localOne]);
    flush(() => closeShortcutLayer());
    expect(second.onBack).toHaveBeenCalledTimes(1);
    expect(document.querySelector('input[name="bot_template_url"]')).toBeNull();
  });

  it("steps back from the link page to the choices and then to the blank form", () => {
    const { onBack } = renderTemplateForm([localOne]);
    openLinkPicker();
    expect(dialogTitle()).toBe("Paste link");
    expect(document.querySelector('input[name="bot_template_url"]')).not.toBeNull();

    // Escape steps back inside the dialog without leaving it.
    flush(() => closeShortcutLayer());
    expect(onBack).not.toHaveBeenCalled();
    expect(dialogTitle()).toBe("Create from template");
    expect(document.querySelector('input[name="bot_template_url"]')).toBeNull();

    // Closing from the first page leaves the whole template flow.
    flush(() => closeShortcutLayer());
    expect(onBack).toHaveBeenCalledTimes(1);
  });

  it("keeps a chosen link when the check fails and clears the error on the way back", async () => {
    const { commands } = commandsWithPreviewError(
      new ApiError(404, "not_found", "This template link is no longer available."),
    );
    stubTemplateFetch();
    renderTemplateForm([localOne], { commands });
    const input = openLinkPicker();
    typeUrl("not-a-link");
    click(checkLinkButton());
    await waitFor(() =>
      expect(document.querySelector("[data-template-error]")?.textContent).toBe(
        "Enter a public template link that starts with https://.",
      ),
    );
    expect(input.value).toBe("not-a-link");

    click(backButton());
    expect(document.querySelector('input[name="bot_template_url"]')).toBeNull();
    click(sourceChoice("url"));
    expect(document.querySelector<HTMLInputElement>('input[name="bot_template_url"]')?.value).toBe(
      "not-a-link",
    );
    expect(document.querySelector("[data-template-error]")).toBeNull();
  });
});

describe("NewBotTemplateForm review", () => {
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
    const { onCreated } = renderTemplateForm([localOne], {
      commands,
      onCreateFromTemplate,
    });

    await loadTemplate();
    expect(dialogTitle()).toBe("Review template");
    expect(uploads).toHaveLength(1);
    expect(uploads[0]).toMatchObject({ url: "/api/bot-template/files", method: "POST" });
    expect(calls).toEqual([{ name: "bot_template_preview", args: { file: DIGEST } }]);

    const root = document.body;
    expect(root.querySelector(".bot-import-review__identity .bav")).not.toBeNull();
    expect(reviewReadout("Description")).toBe("Keeps a shopping list.");
    expect(reviewReadout("Instructions")).toBe("Answer in Chinese.");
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
    expect(root.textContent).toContain(
      "Chats, files, and permissions from the original Bot are not included.",
    );

    // Description and Instructions read as page sections; the plugin choices
    // are in view, and the extra details and script source stay folded.
    const contents = root.querySelector<HTMLDetailsElement>(".bot-import-review__contents");
    const scriptFold = root.querySelector<HTMLDetailsElement>(".bot-import-review__scripts-fold");
    const pluginsFold = root.querySelector<HTMLDetailsElement>(".bot-import-review__plugins-fold");
    expect(contents?.open).toBe(false);
    expect(pluginsFold?.open).toBe(true);
    expect(scriptFold?.open).toBe(false);
    const details = root.querySelector<HTMLDetailsElement>(".bot-template-skill__details");
    expect(details?.open).toBe(false);
    expect(root.textContent).toContain("print('hello')");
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
    const { commands } = commandsWithPreview(previewOf());
    stubUpload();
    renderTemplateForm([localOne], { commands, onCreateFromTemplate: async () => null });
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
    renderTemplateForm([localOne], { commands, onCreateFromTemplate: async () => null });

    const drop = document.querySelector(".new-bot-template__source");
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
    // No soft warning: Create is ready without any confirmation.
    expect(confirmButton().disabled).toBe(false);
  });

  it("creates with an explicit empty plugin selection when all plugins are unchecked", async () => {
    const { commands } = commandsWithPreview(previewOf());
    stubUpload();
    const onCreateFromTemplate = vi.fn(async () => null);
    renderTemplateForm([localOne], { commands, onCreateFromTemplate });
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
    renderTemplateForm([localOne], { commands });
    pickTemplateFile();
    await waitFor(() =>
      expect(document.querySelector("[data-template-hard-warnings]")?.textContent).toContain(
        "Credentials found",
      ),
    );

    const root = document.body;
    expect(dialogTitle()).toBe("Review template");
    expect(root.textContent).toContain("This template contains credentials");
    expect(root.textContent).toContain("skills[0].scripts[0].content");
    expect(root.textContent).toContain("sk-[redacted]");
    expect(root.textContent).toContain(
      "This template contains credentials, so it cannot be imported. Choose another file.",
    );
    expect(root.querySelector(".bot-import-review__origin")?.textContent).toContain(
      "cart.neha-bot",
    );
    expect(root.querySelector("button.new-bot-template__replace")).not.toBeNull();
    // No raw template-derived field renders for a blocked preview.
    expect(root.textContent).not.toContain("Answer in Chinese.");
    expect(root.textContent).not.toContain("Keeps a shopping list.");
    expect(root.textContent).not.toContain("Prefer Taobao.");
    expect(root.textContent).not.toContain("Compare two headphones.");
    expect(root.textContent).not.toContain("Connect email.");
    expect(root.textContent).not.toContain(
      "Chats, files, and permissions from the original Bot are not included.",
    );
    expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
    expect(document.querySelector('input[name="bot_template_description"]')).toBeNull();
    expect(document.querySelector('input[name="import_plugin_office"]')).toBeNull();
    expect(document.querySelector('input[name="template_confirm"]')).toBeNull();
    expect(confirmButton().disabled).toBe(true);
  });

  it("shows a localized refusal and renders no template content when the upload rejects", async () => {
    const { commands, calls } = commandsWithPreview(previewOf());
    const uploads = stubUploadRefused("the template carries credentials at instructions");
    renderTemplateForm([localOne], { commands });
    pickTemplateFile();
    await waitFor(() =>
      expect(document.querySelector("[data-template-error]")?.textContent).toBe(
        "This template cannot be imported. Choose another file.",
      ),
    );
    expect(calls).toEqual([]);
    expect(uploads).toHaveLength(1);
    expect(dialogTitle()).toBe("Create from template");
    const root = document.body;
    expect(root.textContent).not.toContain("Answer in Chinese.");
    expect(root.textContent).not.toContain("Keeps a shopping list.");
    expect(root.textContent).not.toContain("Compare two headphones.");
    expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
    expect(document.querySelector('input[name="import_plugin_office"]')).toBeNull();
    expect(document.querySelector(".roster-create__foot .btn--primary")).toBeNull();
    expect(root.textContent).not.toContain("the template carries credentials");

    // A Chinese interface never shows the Space's English refusal sentence.
    setLocale("zh-CN");
    cleanup();
    document.body.replaceChildren();
    renderTemplateForm([localOne], { commands });
    pickTemplateFile();
    await waitFor(() =>
      expect(document.querySelector("[data-template-error]")?.textContent).toBe(
        "这份模板无法导入。请选择其他文件。",
      ),
    );
    expect(document.body.textContent).not.toContain("the template carries credentials");
  });

  it("refuses a file that is not a .neha-bot without uploading it", async () => {
    const { commands } = commandsWithPreview(previewOf());
    const uploads = stubUpload();
    renderTemplateForm([localOne], { commands });
    click(sourceChoice("file"));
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
    expect(dialogTitle()).toBe("Create from template");
  });

  it("fails closed when the preview names another digest", async () => {
    const preview = previewOf({ file: "f".repeat(64) });
    const { commands, calls } = commandsWithPreview(preview);
    const uploads = stubUpload();
    renderTemplateForm([localOne], { commands, onCreateFromTemplate: async () => null });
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
    expect(root.querySelector(".roster-create__foot .btn--primary")).toBeNull();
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
    renderTemplateForm([localOne], { commands, onCreateFromTemplate });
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

    // Replace steps back to the two sources; the dialog keeps no consent and
    // no preview from the first file.
    click(root.querySelector("button.new-bot-template__replace"));
    expect(dialogTitle()).toBe("Create from template");
    expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
    expect(document.querySelector('input[name="template_confirm"]')).toBeNull();
    pickTemplateFile();
    await waitFor(() =>
      expect(root.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value).toBe(
        "Cart",
      ),
    );
    expect(previewCalls).toEqual([first, second]);
    expect(computerSelect().value).toBe("");
    expect(confirm()?.checked).toBe(false);
    expect(confirmButton().disabled).toBe(true);
  });
});

describe("NewBotTemplateForm link", () => {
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
    const { onCreated } = renderTemplateForm([localOne], {
      commands,
      onCreateFromTemplate,
    });

    typeUrl(TEMPLATE_URL);
    const input = document.querySelector<HTMLInputElement>('input[name="bot_template_url"]');
    flush(() => fireEvent.keyDown(input as HTMLInputElement, { key: "Enter" }));
    await waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value,
      ).toBe("Cart"),
    );
    expect(dialogTitle()).toBe("Review template");
    expect(calls).toEqual([{ name: "bot_template_preview", args: { url: TEMPLATE_URL } }]);
    expect(fetches).toEqual([{ url: `/api/bot-template/files/${DIGEST}`, method: "GET" }]);

    const root = document.body;
    expect(reviewReadout("Description")).toBe("Keeps a shopping list.");
    expect(reviewReadout("Instructions")).toBe("Answer in Chinese.");
    expect(root.textContent).toContain("Answer in Chinese.");
    expect(root.textContent).toContain("Prefer Taobao.");
    expect(root.textContent).toContain("Compare two headphones.");
    expect(root.textContent).toContain("Connect email.");
    expect(root.textContent).toContain("This template includes skill scripts.");
    expect(root.textContent).toContain("a***@example.com");
    expect(root.querySelector(".bot-import-review__origin")?.textContent).toContain(TEMPLATE_URL);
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
    renderTemplateForm([localOne], { commands });
    typeUrl(TEMPLATE_URL);
    click(checkLinkButton());
    await waitFor(() =>
      expect(document.querySelector("[data-template-hard-warnings]")?.textContent).toContain(
        "Credentials found",
      ),
    );

    const root = document.body;
    expect(dialogTitle()).toBe("Review template");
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
      renderTemplateForm([localOne], { commands });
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
      expect(confirmButton().textContent).toBe("Check link");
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
      renderTemplateForm([localOne], { commands });
      typeUrl(TEMPLATE_URL);
      click(checkLinkButton());
      await waitFor(() =>
        expect(document.querySelector("[data-template-error]")?.textContent).toBe(message),
      );
      expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
      expect(document.querySelector('input[name="import_plugin_office"]')).toBeNull();
      expect(confirmButton().textContent).toBe("Check link");
      cleanup();
      document.body.replaceChildren();
    }
  });

  it("shows an inline hint for an empty or non-https link without a request", async () => {
    const { commands, calls } = commandsWithPreview(previewOf());
    const fetches = stubTemplateFetch();
    renderTemplateForm([localOne], { commands });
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
    expect(confirmButton().textContent).toBe("Check link");
  });

  it("checks a pasted public template link automatically without clicking Check link", async () => {
    const { commands, calls } = commandsWithPreview(previewOf());
    stubTemplateFetch();
    renderTemplateForm([localOne], { commands });
    const input = openLinkPicker();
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
    expect(dialogTitle()).toBe("Review template");
    expect(input.value).toBe(TEMPLATE_URL);
  });

  it("does not auto-check pasted text that is not a single public template URL", async () => {
    const { commands, calls } = commandsWithPreview(previewOf());
    stubTemplateFetch();
    renderTemplateForm([localOne], { commands });
    const input = openLinkPicker();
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
    renderTemplateForm([localOne], { commands });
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

  it("clears a loaded link preview and its confirmation when the link text changes", async () => {
    const preview = previewOf({ warnings: softWarnings });
    const { commands, calls } = commandsWithPreview(preview);
    stubTemplateFetch();
    renderTemplateForm([localOne], { commands });
    typeUrl(TEMPLATE_URL);
    click(checkLinkButton());
    await waitFor(() =>
      expect(document.querySelector('input[name="bot_template_name"]')).not.toBeNull(),
    );
    expect(document.querySelector('input[name="template_confirm"]')).not.toBeNull();

    click(backButton());
    expect(dialogTitle()).toBe("Create from template");
    click(sourceChoice("url"));
    typeUrl(`${TEMPLATE_URL}?edited=1`);
    expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
    expect(document.querySelector('input[name="template_confirm"]')).toBeNull();
    expect(document.querySelector("[data-template-error]")).toBeNull();
    expect(calls).toHaveLength(1);
  });

  it("discards a link preview from before the reader stepped back and checked another", async () => {
    const firstUrl = "https://pages.example/t/first";
    const secondUrl = "https://pages.example/t/second";
    let rejectFirst: (reason: unknown) => void = () => {};
    const firstCheck = new Promise<BotTemplatePreviewResult>((_resolve, reject) => {
      rejectFirst = reject;
    });
    const calls: unknown[] = [];
    const commands = {
      command: vi.fn(async (name: string, args: unknown) => {
        if (name !== "bot_template_preview") throw new Error(`unexpected command ${name}`);
        calls.push(args);
        if ((args as { url?: string }).url === firstUrl) return firstCheck;
        return previewOf();
      }),
    } as unknown as Commands;
    stubTemplateFetch();
    renderTemplateForm([localOne], { commands, onCreateFromTemplate: async () => null });

    typeUrl(firstUrl);
    click(checkLinkButton());
    await waitFor(() => expect(calls).toHaveLength(1));

    // Step back while the first link is still being checked, then check a
    // second link that answers at once.
    click(backButton());
    click(sourceChoice("url"));
    typeUrl(secondUrl);
    click(checkLinkButton());
    await waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value,
      ).toBe("Cart"),
    );
    expect(calls).toEqual([{ url: firstUrl }, { url: secondUrl }]);

    // The first answer arrives after the reader moved on: it must not replace
    // the second review or put its refusal over it.
    rejectFirst(new ApiError(404, "not_found", "This template link is no longer available."));
    await Promise.resolve();
    expect(dialogTitle()).toBe("Review template");
    expect(document.querySelector("[data-template-error]")).toBeNull();
    expect(document.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value).toBe(
      "Cart",
    );
  });
});

describe("NewBotTemplateForm creation failures", () => {
  it("keeps the review and shows the Space's refusal so the owner can retry", async () => {
    const { commands } = commandsWithPreview(previewOf());
    stubUpload();
    let attempt = 0;
    const onCreateFromTemplate = vi.fn(async () => {
      attempt += 1;
      return attempt === 1 ? "The Space could not create the Bot." : null;
    });
    const { onCreated } = renderTemplateForm([localOne], { commands, onCreateFromTemplate });
    await loadTemplate();
    expect(confirmButton().disabled).toBe(false);

    click(confirmButton());
    await waitFor(() =>
      expect(document.querySelector(".roster-create .roster__form-error")?.textContent).toBe(
        "The Space could not create the Bot.",
      ),
    );
    expect(onCreated).not.toHaveBeenCalled();
    expect(dialogTitle()).toBe("Review template");
    expect(document.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value).toBe(
      "Cart",
    );

    click(confirmButton());
    await waitFor(() => expect(onCreated).toHaveBeenCalledTimes(1));
    expect(onCreateFromTemplate).toHaveBeenCalledTimes(2);
  });
});

describe("NewBotForm Add another computer menu item", () => {
  it("opens Computers from the Computer menu when custom computers exist", () => {
    const onOpenComputers = vi.fn();
    const onCancel = vi.fn();
    render(() => (
      <NewBotForm
        computers={[hostedDefault, localOne]}
        onCreate={vi.fn(async () => null)}
        onOpenComputers={onOpenComputers}
        onCancel={onCancel}
        onCreated={vi.fn()}
      />
    ));
    click(computerRow());
    const addAnother = screen.getByRole("menuitem", { name: "Add another computer…" });
    click(addAnother);
    expect(onOpenComputers).toHaveBeenCalledTimes(1);
    expect(onCancel).not.toHaveBeenCalled();
  });
});
