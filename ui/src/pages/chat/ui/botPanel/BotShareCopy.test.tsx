import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type Bot, type Commands, ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { BotTemplateExportResult, TemplateSecretHit } from "../../model/botTemplate";
import BotShareCopy from "./BotShareCopy";

const DRAFT_DIGEST = "a".repeat(64);
const UPLOAD_DIGEST = "b".repeat(64);
const EXPORT_DIGEST = "c".repeat(64);
const FIRST_DIGEST = "d".repeat(64);
const SECOND_DIGEST = "e".repeat(64);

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

function templateBytesNamed(name: string): Uint8Array {
  return new TextEncoder().encode(JSON.stringify({ ...templateValue, name }));
}

function botOf(overrides: Partial<Bot> = {}): Bot {
  return {
    id: "b1",
    owner: "u1",
    name: "白露",
    description: "为小学生准备五分钟英语晨读。",
    picture: null,
    ...overrides,
  } as unknown as Bot;
}

function softWarning(): TemplateSecretHit {
  return {
    path: "guidelines[0]",
    severity: "soft_warning",
    rule: "email",
    snippet: "a***@example.com",
  };
}

function exportResult(
  file: string,
  file_name: string,
  warnings: TemplateSecretHit[] = [],
): BotTemplateExportResult {
  return { file, file_name, name: "Cart", size: templateBytes.byteLength, warnings };
}

interface Plan {
  initialWarnings?: TemplateSecretHit[];
  savedWarnings?: TemplateSecretHit[];
  savedName?: string;
  initialError?: Error;
  uploadError?: { status: number; code: string; message: string };
  deferUpload?: { promise: Promise<void>; resolve: () => void };
}

function commandsFor(plan: Plan = {}) {
  const calls: { name: string; args: Record<string, unknown> }[] = [];
  const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
    calls.push({ name, args });
    if (name !== "bot_template_export") throw new Error(`unexpected command ${name}`);
    if (args.file === undefined) {
      if (plan.initialError) throw plan.initialError;
      return exportResult(DRAFT_DIGEST, "Cart.neha-bot", plan.initialWarnings ?? []);
    }
    return exportResult(
      EXPORT_DIGEST,
      plan.savedName ?? "Cart Copy.neha-bot",
      plan.savedWarnings ?? [],
    );
  });
  return { command, calls, commands: { command } as unknown as Commands };
}

function installFetch(plan: Plan = {}) {
  const calls: { url: string; method: string; body?: unknown }[] = [];
  const fetchMock = vi.fn(async (input: RequestInfo | URL, init?: RequestInit) => {
    const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
    const method = init?.method ?? "GET";
    calls.push({ url, method, body: init?.body });
    if (method === "POST" && url === "/api/bot-template/files") {
      if (plan.deferUpload) await plan.deferUpload.promise;
      if (plan.uploadError) {
        return new Response(
          JSON.stringify({ code: plan.uploadError.code, message: plan.uploadError.message }),
          { status: plan.uploadError.status, headers: { "content-type": "application/json" } },
        );
      }
      const body = init?.body as Uint8Array;
      return new Response(JSON.stringify({ file: UPLOAD_DIGEST, size: body.byteLength }), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    }
    if (url === `/api/bot-template/files/${DRAFT_DIGEST}`) {
      return new Response(templateBytes as unknown as BodyInit, { status: 200 });
    }
    if (url === `/api/bot-template/files/${EXPORT_DIGEST}`) {
      return new Response(templateBytes as unknown as BodyInit, { status: 200 });
    }
    return new Response(JSON.stringify({ code: "not_found", message: "missing" }), {
      status: 404,
      headers: { "content-type": "application/json" },
    });
  });
  globalThis.fetch = fetchMock as unknown as typeof fetch;
  return { fetchMock, calls };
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

function mount(
  options: {
    plan?: Plan;
    commands?: Commands;
    bot?: Bot;
    active?: () => boolean;
    onPrepare?: () => void;
    onClose?: () => void;
    onBusyChange?: (busy: boolean) => void;
  } = {},
) {
  const plan = options.plan ?? {};
  const fetchState = installFetch(plan);
  const commandState = commandsFor(plan);
  const onPrepare = options.onPrepare ?? vi.fn();
  const onClose = options.onClose ?? vi.fn();
  const view = render(() => (
    <BotShareCopy
      bot={options.bot ?? botOf()}
      commands={options.commands ?? commandState.commands}
      active={options.active?.()}
      onPrepare={onPrepare}
      onClose={onClose}
      onBusyChange={options.onBusyChange}
    />
  ));
  return { view, ...fetchState, ...commandState, onPrepare, onClose };
}

function saveButton(): HTMLButtonElement {
  const button = document.querySelector<HTMLButtonElement>("[data-bot-copy-save]");
  if (!button) throw new Error("no save copy button");
  return button;
}

async function waitForLoaded(view: { container: HTMLElement }) {
  await waitFor(() =>
    expect(view.container.querySelector("[data-bot-copy-contents]")).not.toBeNull(),
  );
}

describe("BotShareCopy", () => {
  it("reads the newest stored draft on mount and opens the compact review without exporting", async () => {
    const { view, calls, fetchMock, onPrepare, onClose } = mount();
    await waitForLoaded(view);
    expect(calls).toEqual([{ name: "bot_template_export", args: { bot: "b1", raw: false } }]);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(view.container.querySelector(".dialog__body.bot-share-copy__body")).not.toBeNull();
    expect(view.container.querySelector(".dialog__foot.bot-share-copy__foot")).not.toBeNull();
    expect(view.container.textContent).toContain("Cart");
    expect(view.container.textContent).not.toContain("白露");
    expect(view.container.textContent).toContain("Keeps a shopping list.");
    expect(view.container.textContent).toContain("No chats, files, or accounts.");
    expect(view.container.textContent).not.toContain("A shared file can't be taken back.");
    expect(view.container.querySelector('input[name="template_name"]')).toBeNull();
    const contents = view.container.querySelector<HTMLDetailsElement>("[data-bot-copy-contents]");
    expect(contents?.open).toBe(false);
    expect(contents?.querySelector("summary")?.textContent).toContain(
      "2 guidelines · 1 skill · 1 script",
    );
    expect(saveButton().disabled).toBe(false);
    expect(
      view.container.querySelector<HTMLInputElement>('input[name="template_guideline_0"]')?.checked,
    ).toBe(true);
    expect(anchorClicks).toEqual([]);
    expect(onPrepare).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();

    click(contents?.querySelector("summary") ?? null);
    expect(contents?.open).toBe(true);
    expect(view.container.textContent).toContain("Answer in Chinese.");
    expect(view.container.textContent).toContain("# Price Check");
    expect(view.container.textContent).toContain("print('hi')");
    expect(calls.filter((call) => call.name === "bot_template_export")).toHaveLength(1);
  });

  it("saves only the reviewed edits after uploading and re-exporting", async () => {
    const { view, calls, fetchMock } = mount({ plan: { savedName: "Cart Copy.neha-bot" } });
    await waitForLoaded(view);

    click(view.container.querySelector("[data-bot-copy-edit]"));
    const name = view.container.querySelector<HTMLInputElement>('input[name="template_name"]');
    const description = view.container.querySelector<HTMLInputElement>(
      'input[name="template_description"]',
    );
    expect(name?.value).toBe("Cart");
    expect(description?.value).toBe("Keeps a shopping list.");
    typeInto(name, "Cart Copy");
    typeInto(description, "Clean cart.");

    click(view.container.querySelector("[data-bot-copy-contents] summary"));
    click(view.container.querySelector('input[name="template_guideline_1"]'));
    click(view.container.querySelector('input[name="template_skill_0"]'));
    click(view.container.querySelector('input[name="template_plugin_office"]'));
    expect(view.container.textContent).toContain("1 guideline · 1 starter");

    click(saveButton());
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-copy-done]")?.textContent).toContain(
        "Saved Cart Copy.neha-bot",
      ),
    );
    expect(calls).toEqual([
      { name: "bot_template_export", args: { bot: "b1", raw: false } },
      {
        name: "bot_template_export",
        args: { bot: "b1", raw: false, file: UPLOAD_DIGEST },
      },
    ]);
    const upload = fetchMock.mock.calls.find((call) => call[1]?.method === "POST");
    expect(upload?.[0]).toBe("/api/bot-template/files");
    const uploaded = JSON.parse(
      new TextDecoder().decode(upload?.[1]?.body as Uint8Array),
    ) as Record<string, unknown>;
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
    expect(anchorClicks).toEqual([{ href: "blob:template", download: "Cart Copy.neha-bot" }]);
  });

  it("confirms soft warnings and rescans after an edit", async () => {
    const warning = softWarning();
    const { view, calls, fetchMock } = mount({
      plan: { initialWarnings: [warning], savedWarnings: [warning] },
    });
    await waitForLoaded(view);
    expect(view.container.textContent).toContain("Possible personal details");
    expect(view.container.textContent).toContain("guidelines[0]");
    expect(view.container.textContent).toContain("a***@example.com");
    expect(saveButton().disabled).toBe(true);
    const confirm = () =>
      view.container.querySelector<HTMLInputElement>('input[name="template_confirm"]');
    expect(confirm()?.checked).toBe(false);

    click(confirm());
    expect(saveButton().disabled).toBe(false);

    click(view.container.querySelector("[data-bot-copy-edit]"));
    typeInto(view.container.querySelector('input[name="template_name"]'), "Cart Copy");
    await waitFor(() =>
      expect(view.container.textContent).not.toContain("Possible personal details"),
    );
    expect(confirm()).toBeNull();
    expect(saveButton().disabled).toBe(false);

    click(saveButton());
    await waitFor(() => expect(view.container.textContent).toContain("Possible personal details"));
    expect(confirm()?.checked).toBe(false);
    expect(saveButton().disabled).toBe(true);
    expect(anchorClicks).toEqual([]);
    expect(fetchMock.mock.calls.filter((call) => call[1]?.method !== "POST")).toHaveLength(1);
    expect(calls.filter((call) => call.name === "bot_template_export")).toHaveLength(2);

    click(confirm());
    click(saveButton());
    await waitFor(() => expect(anchorClicks).toHaveLength(1));
    expect(calls.filter((call) => call.name === "bot_template_export")).toHaveLength(3);
    expect(fetchMock.mock.calls.filter((call) => call[1]?.method === "POST")).toHaveLength(2);
  });

  it("shows a refused export without template fields and retries on request", async () => {
    let attempts = 0;
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      if (name !== "bot_template_export") throw new Error(`unexpected command ${name}`);
      attempts += 1;
      if (attempts === 1) {
        throw new ProtocolError(
          "invalid_argument",
          "the template carries credentials at description",
        );
      }
      return exportResult(DRAFT_DIGEST, "Cart.neha-bot");
    });
    const { view } = mount({ commands: { command } as unknown as Commands });
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "the template carries credentials at description",
      ),
    );
    expect(view.container.querySelector("[data-bot-copy-contents]")).toBeNull();
    expect(view.container.querySelector('input[name="template_name"]')).toBeNull();
    expect(view.container.querySelector("[data-bot-copy-save]")).toBeNull();
    expect(anchorClicks).toEqual([]);
    click(view.container.querySelector("[data-bot-copy-retry]"));
    await waitForLoaded(view);
    expect(attempts).toBe(2);
  });

  it("reports an upload refusal and downloads nothing", async () => {
    const uploadError = {
      status: 400,
      code: "invalid_argument",
      message: "the template carries credentials at description",
    };
    const { view, calls, fetchMock } = mount({ plan: { uploadError } });
    await waitForLoaded(view);
    click(view.container.querySelector("[data-bot-copy-edit]"));
    typeInto(
      view.container.querySelector('input[name="template_description"]'),
      "Email me at a@example.com",
    );
    click(saveButton());
    await waitFor(() =>
      expect(view.container.querySelector("[data-template-action-error]")?.textContent).toBe(
        uploadError.message,
      ),
    );
    expect(calls.filter((call) => call.name === "bot_template_export")).toHaveLength(1);
    expect(fetchMock.mock.calls.filter((call) => call[1]?.method === "POST")).toHaveLength(1);
    expect(anchorClicks).toEqual([]);
  });

  it("falls back immediately to a raw snapshot when no draft exists and offers optional polish", async () => {
    const onPrepare = vi.fn();
    const onClose = vi.fn();
    const calls: { name: string; args: Record<string, unknown> }[] = [];
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      calls.push({ name, args });
      if (name !== "bot_template_export") throw new Error(`unexpected command ${name}`);
      if (args.raw !== true) {
        throw new ProtocolError(
          "not_found",
          "there is no template draft for this Bot; share it as a template first or export with --raw",
        );
      }
      return exportResult(DRAFT_DIGEST, "Cart.neha-bot");
    });
    const { view, fetchMock } = mount({
      commands: { command } as unknown as Commands,
      onPrepare,
      onClose,
    });
    await waitForLoaded(view);
    expect(calls).toEqual([
      { name: "bot_template_export", args: { bot: "b1", raw: false } },
      { name: "bot_template_export", args: { bot: "b1", raw: true } },
    ]);
    expect(fetchMock).toHaveBeenCalledTimes(1);
    expect(saveButton().disabled).toBe(false);
    expect(onPrepare).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    const prepare = view.container.querySelector<HTMLButtonElement>("[data-bot-copy-prepare]");
    expect(prepare?.textContent).toBe("Ask 白露 to add setup notes and starter prompts");
    click(prepare);
    expect(onPrepare).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("offers prepare alongside retry when raw fallback is blocked by credentials", async () => {
    const onPrepare = vi.fn();
    const onClose = vi.fn();
    const command = vi.fn(async (name: string, args: Record<string, unknown>) => {
      if (name !== "bot_template_export") throw new Error(`unexpected command ${name}`);
      if (args.raw !== true) {
        throw new ProtocolError("not_found", "no draft");
      }
      throw new ProtocolError(
        "invalid_argument",
        "the template carries credentials at instructions",
      );
    });
    const { view } = mount({
      commands: { command } as unknown as Commands,
      onPrepare,
      onClose,
    });
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBe(
        "the template carries credentials at instructions",
      ),
    );
    expect(view.container.querySelector("[data-bot-copy-retry]")).not.toBeNull();
    const prepare = view.container.querySelector<HTMLButtonElement>("[data-bot-copy-prepare]");
    expect(prepare?.textContent).toBe("Ask 白露 to prepare one");
    click(prepare);
    expect(onPrepare).toHaveBeenCalledTimes(1);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("waits to read until the pane is active and keeps edits across a hidden interval", async () => {
    const [active, setActive] = createSignal(false);
    const { view, calls, fetchMock } = mount({ active });
    await waitFor(() => expect(view.container.querySelector("[data-bot-copy]")).not.toBeNull());
    expect(calls).toEqual([]);
    expect(fetchMock).not.toHaveBeenCalled();
    flush(() => setActive(true));
    await waitForLoaded(view);
    expect(calls).toHaveLength(1);
    click(view.container.querySelector("[data-bot-copy-edit]"));
    typeInto(view.container.querySelector('input[name="template_name"]'), "My Copy");
    flush(() => setActive(false));
    flush(() => setActive(true));
    expect(
      view.container.querySelector<HTMLInputElement>('input[name="template_name"]')?.value,
    ).toBe("My Copy");
    expect(calls).toHaveLength(1);
    expect(fetchMock.mock.calls.filter((call) => call[1]?.method !== "POST")).toHaveLength(1);
  });

  it("ignores a stale draft result after the Bot changes", async () => {
    const pending = new Map<string, (value: BotTemplateExportResult) => void>();
    const command = vi.fn(
      (name: string, args: Record<string, unknown>) =>
        new Promise<BotTemplateExportResult>((resolve) => {
          if (name !== "bot_template_export") throw new Error(`unexpected command ${name}`);
          pending.set(String(args.bot), resolve);
        }),
    );
    const [bot, setBot] = createSignal(botOf({ id: "b1" }));
    const fetchMock = vi.fn(async (input: RequestInfo | URL) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      if (url.endsWith(FIRST_DIGEST)) {
        return new Response(templateBytesNamed("First") as unknown as BodyInit, { status: 200 });
      }
      if (url.endsWith(SECOND_DIGEST)) {
        return new Response(templateBytesNamed("Second") as unknown as BodyInit, { status: 200 });
      }
      return new Response(JSON.stringify({ code: "not_found", message: "missing" }), {
        status: 404,
        headers: { "content-type": "application/json" },
      });
    });
    globalThis.fetch = fetchMock as unknown as typeof fetch;
    const view = render(() => (
      <BotShareCopy
        bot={bot()}
        commands={{ command } as unknown as Commands}
        onPrepare={() => {}}
        onClose={() => {}}
      />
    ));
    await waitFor(() => expect(pending.has("b1")).toBe(true));
    flush(() => setBot(botOf({ id: "b2", name: "Second" })));
    await waitFor(() => expect(pending.has("b2")).toBe(true));
    const second = pending.get("b2");
    const first = pending.get("b1");
    second?.(exportResult(SECOND_DIGEST, "Second.neha-bot"));
    await waitFor(() => expect(view.container.textContent).toContain("Second"));
    first?.(exportResult(FIRST_DIGEST, "First.neha-bot"));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(view.container.textContent).toContain("Second");
    expect(view.container.textContent).not.toContain("First");
    expect(fetchMock.mock.calls.some((call) => String(call[0]).includes(FIRST_DIGEST))).toBe(false);
  });

  it("marks the pane busy for a save and ignores a second press while it runs", async () => {
    let resolveUpload: (() => void) | undefined;
    const deferUpload = {
      promise: new Promise<void>((resolve) => {
        resolveUpload = resolve;
      }),
      resolve: () => resolveUpload?.(),
    };
    const onBusyChange = vi.fn();
    const { view, fetchMock } = mount({ plan: { deferUpload }, onBusyChange });
    await waitForLoaded(view);
    expect(onBusyChange).toHaveBeenLastCalledWith(false);
    click(saveButton());
    await waitFor(() => expect(saveButton().disabled).toBe(true));
    expect(saveButton().getAttribute("aria-busy")).toBe("true");
    expect(saveButton().textContent).toContain("Preparing file…");
    expect(onBusyChange).toHaveBeenLastCalledWith(true);
    fireEvent.click(saveButton());
    expect(fetchMock.mock.calls.filter((call) => call[1]?.method === "POST")).toHaveLength(1);
    deferUpload.resolve();
    await waitFor(() => expect(anchorClicks).toHaveLength(1));
    await waitFor(() => expect(onBusyChange).toHaveBeenLastCalledWith(false));
    expect(fetchMock.mock.calls.filter((call) => call[1]?.method === "POST")).toHaveLength(1);
  });
});
