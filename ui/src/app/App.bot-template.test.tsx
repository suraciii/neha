// The Bot template's public link through the real App: the owner's status read
// is shared by the Chat card and the Bot settings panel, publishing from the
// review drawer updates both, revoking in the panel moves both to Revoked, and
// a Local or non-serving Space never asks for or shows a link.
import { cleanup, fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { BotTemplateCardReference, BotTemplateSummary } from "@/pages/chat";
import { t } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import { element, openBotPanel, openChat, useView, type View } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

const FILE = "a".repeat(64);
const NEW_FILE = "b".repeat(64);
const PUBLISHED_AT = "2026-01-02T03:04:00.000Z";
const templateValue = {
  format: "neha-bot-template",
  version: 1,
  name: "Cart",
  description: "Keeps a shopping list.",
  guidelines: ["Prefer Taobao."],
};
const templateBytes = new TextEncoder().encode(JSON.stringify(templateValue));
const newTemplateValue = {
  ...templateValue,
  name: "Cart",
  description: "Keeps a shopping list and compares prices.",
};
const newTemplateBytes = new TextEncoder().encode(JSON.stringify(newTemplateValue));

function summaryOf(overrides: Partial<BotTemplateSummary> = {}): BotTemplateSummary {
  return {
    name: "Cart",
    description: "Keeps a shopping list.",
    guidelines: 1,
    starter_prompts: 0,
    skills: 0,
    skill_scripts: 0,
    plugins: 0,
    setup_notes: 0,
    soft_warnings: 0,
    ...overrides,
  };
}

function referenceOf(overrides: Partial<BotTemplateCardReference> = {}): BotTemplateCardReference {
  return {
    mode: "draft",
    summary: summaryOf(),
    file: FILE,
    size: templateBytes.byteLength,
    excluded_notes: 0,
    excluded_plugins: 0,
    ...overrides,
  };
}

// The HTTP answers the drawer reads: the template file it opens and the upload
// the publish flow sends. The fake Space's commands answer preview and export.
function serveTemplateFiles(
  options: { files?: Record<string, Uint8Array>; upload?: { file: string } } = {},
): { requests: string[]; upload: { file: string } } {
  const files = options.files ?? { [FILE]: templateBytes };
  const upload = options.upload ?? { file: FILE };
  const requests: string[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(
    async (input: RequestInfo | URL, init?: RequestInit) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      const path = new URL(url, "http://space.test").pathname;
      const method = init?.method ?? "GET";
      requests.push(`${method} ${path}`);
      if (path === "/api/space/invitations/received-count") {
        return new Response(JSON.stringify({ pending_count: 0 }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      if (method === "POST" && path === "/api/bot-template/files") {
        const body = init?.body as Uint8Array;
        space.templateFiles[upload.file] = new TextDecoder().decode(body);
        return new Response(JSON.stringify({ file: upload.file, size: body.byteLength }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      if (method === "GET" && path.startsWith("/api/bot-template/files/")) {
        const file = decodeURIComponent(path.slice("/api/bot-template/files/".length));
        const bytes =
          files[file] ??
          (space.templateFiles[file] !== undefined
            ? new TextEncoder().encode(space.templateFiles[file])
            : undefined);
        if (bytes !== undefined) return new Response(bytes as unknown as BodyInit, { status: 200 });
      }
      return new Response("not found", { status: 404 });
    },
  );
  return { requests, upload };
}

function templateCard(view: View): HTMLElement {
  return element<HTMLElement>(view, "[data-bot-template-card]");
}

function sentTexts(): string[] {
  return (space.sent as { text?: string }[]).map((sent) => sent.text ?? "");
}

// The fake Space treats the first owned Bot as Primary when no Bot is named.
// Name another owned Bot as Primary so Scout (b1) is an ordinary Bot whose
// public template link the owner manages.
function scoutIsNotPrimary(): void {
  space.extraBots = [space.otherBot];
  space.primaryBot = space.otherBot.id;
}

function drawerPrimary(): HTMLButtonElement {
  const button = document.querySelector<HTMLButtonElement>(
    ".bot-template-drawer .dialog__foot .btn--primary",
  );
  if (!button) throw new Error("no drawer primary action");
  return button;
}

function panelButton(view: View, text: string): HTMLButtonElement {
  const button = [...view.container.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => known.textContent?.trim() === text,
  );
  if (!button) throw new Error(`no ${text} button in the panel`);
  return button;
}

// Opens the Bot's Share sheet, picks its Send a copy pane, and presses the
// guarded prepare action that asks the Bot to curate a new draft.
async function prepareCopyFromShare(view: View): Promise<void> {
  await openBotPanel(view);
  flush(() => fireEvent.click(element<HTMLButtonElement>(view, "[data-bot-share]")));
  await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeTruthy());
  const tab = [
    ...document.querySelectorAll<HTMLButtonElement>("[data-bot-share-tabs] .segmented__item"),
  ].find((known) => known.textContent?.trim() === t("bot.share.mode.copy"));
  if (!tab) throw new Error("no Send a copy tab");
  flush(() => fireEvent.click(tab));
  await waitFor(() => expect(document.querySelector("[data-bot-copy-prepare]")).toBeTruthy());
  flush(() =>
    fireEvent.click(
      document.querySelector<HTMLButtonElement>("[data-bot-copy-prepare]") as HTMLButtonElement,
    ),
  );
}

const TEMPLATE_URL = "https://pages.example/t/token-1";

function formRoot(): ParentNode {
  const dialog = document.querySelector<HTMLElement>(".dialog.roster-create");
  if (!dialog) throw new Error("no New Bot dialog");
  return dialog;
}

function formButton(text: string): HTMLButtonElement {
  const button = [...formRoot().querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => (known.getAttribute("aria-label") ?? known.textContent?.trim()) === text,
  );
  if (!button) throw new Error(`no ${text} button in the New Bot dialog`);
  return button;
}

// Opens New → New Bot and chooses the template link source, leaving the URL
// field ready for the test's link.
async function openLinkNewBot(): Promise<HTMLInputElement> {
  const plus = [...document.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) =>
      known.classList.contains("roster__new") ||
      (known.getAttribute("aria-label") ?? known.textContent?.trim()) === "New",
  );
  if (!plus) throw new Error("no New button in the roster");
  flush(() => fireEvent.click(plus));
  const item = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
    (known) => known.textContent?.trim() === "New Bot",
  );
  if (!item) throw new Error("no New Bot menu item");
  flush(() => fireEvent.click(item));
  await waitFor(() => expect(document.querySelector(".dialog.roster-create")).toBeTruthy());
  flush(() => fireEvent.click(formButton("From template")));
  const pasteLink = await waitFor(() => {
    const option = formRoot().querySelector<HTMLButtonElement>('[data-template-source="url"]');
    if (!option) throw new Error("no template link choice");
    return option;
  });
  flush(() => fireEvent.click(pasteLink));
  const input = document.querySelector<HTMLInputElement>('input[name="bot_template_url"]');
  if (!input) throw new Error("no template URL input");
  return input;
}

async function checkLink(input: HTMLInputElement, url: string): Promise<void> {
  flush(() => fireEvent.input(input, { target: { value: url } }));
  flush(() => fireEvent.click(formButton("Check link")));
}

async function waitForPublishedCard(view: View): Promise<void> {
  await waitFor(() => {
    const card = templateCard(view);
    expect(card.getAttribute("data-bot-template-card")).toBe("published");
    expect(card.querySelector(".bot-template-link__address")?.textContent).toBe(
      space.templateLinks.b1?.url,
    );
  });
}

describe("the Bot template public link", () => {
  it("reads the owner's status and publishes from the Chat card into the card and Bot panel", async () => {
    serveTemplateFiles();
    scoutIsNotPrimary();
    space.showBotTemplateCard(referenceOf());
    const view = await openChat({ bootstrap: { public_pages_enabled: true } });

    await waitFor(() => expect(space.templateLinkReads).toContain("b1"));
    await waitFor(() =>
      expect(templateCard(view).getAttribute("data-template-action")).toBe("publish"),
    );
    const review = templateCard(view).querySelector<HTMLButtonElement>(".btn--primary");
    if (!review) throw new Error("no review action on the draft card");
    expect(review.textContent).toBe("Share a copy");
    flush(() => fireEvent.click(review));

    await waitFor(() => expect(document.querySelector(".bot-template-drawer")).toBeTruthy());
    await waitFor(() => expect(drawerPrimary().textContent).toBe("Publish"));
    flush(() => fireEvent.click(drawerPrimary()));

    await waitFor(() => expect(space.templateLinkPublishes).toEqual([{ bot: "b1", file: FILE }]));
    await waitFor(() =>
      expect(
        document.querySelector('.bot-template-drawer [data-template-link="active"]'),
      ).toBeTruthy(),
    );
    expect(space.templateLinks.b1?.url).toMatch(/^https:\/\/pages\.example\/t\//);
    expect(space.templateLinks.b1?.file).toBe(FILE);
    await waitFor(() => expect(drawerPrimary().textContent).toBe("Save copy file"));

    // Close the drawer: the Card behind now shows the published link.
    await waitFor(() =>
      expect(
        document.querySelector<HTMLButtonElement>(".bot-template-drawer .dialog__close")?.disabled,
      ).toBe(false),
    );
    const close = document.querySelector<HTMLButtonElement>(".bot-template-drawer .dialog__close");
    if (!close) throw new Error("no drawer Close");
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.querySelector(".bot-template-drawer")).toBeNull());
    await waitForPublishedCard(view);
    expect(templateCard(view).querySelector(".bot-template-link__qr")).toBeTruthy();
    expect(templateCard(view).querySelector(".btn--primary")).toBeNull();
    expect(templateCard(view).querySelector('[data-template-link="active"]')).toBeTruthy();

    // The Bot settings panel reads the same shared status.
    await openBotPanel(view);
    await waitFor(() =>
      expect(
        view.container
          .querySelector("[data-bot-template-link]")
          ?.getAttribute("data-bot-template-link"),
      ).toBe("active"),
    );
    const section = element<HTMLElement>(view, "[data-bot-template-link]");
    expect(section.querySelector(".bot-template-link__address")?.textContent).toBe(
      space.templateLinks.b1?.url,
    );
    expect(section.querySelector(".bot-template-link__qr")).toBeTruthy();
    expect(section.querySelector(".copy-button")?.getAttribute("aria-label")).toBe("Copy link");
    expect(panelButton(view, "Update template")).toBeTruthy();
    expect(panelButton(view, "Revoke link")).toBeTruthy();
  });

  it("revokes from the Bot panel and moves the panel and Chat card to Revoked", async () => {
    serveTemplateFiles();
    scoutIsNotPrimary();
    space.templateLinks.b1 = {
      file: FILE,
      url: "https://pages.example/t/token-1",
      published_at: PUBLISHED_AT,
      updated_at: PUBLISHED_AT,
      revoked_at: null,
    };
    space.showBotTemplateCard(referenceOf());
    const view = await openChat({ bootstrap: { public_pages_enabled: true } });
    await waitForPublishedCard(view);

    await openBotPanel(view);
    await waitFor(() =>
      expect(
        view.container
          .querySelector("[data-bot-template-link]")
          ?.getAttribute("data-bot-template-link"),
      ).toBe("active"),
    );
    flush(() => fireEvent.click(panelButton(view, "Revoke link")));
    const armed = view.container.querySelector<HTMLFieldSetElement>(".inline-confirm");
    if (!armed) throw new Error("no revoke confirmation on the panel");
    const buttons = [...armed.querySelectorAll<HTMLButtonElement>("button")];
    expect(buttons.map((button) => button.textContent)).toEqual(["Cancel", "Revoke link"]);
    flush(() => fireEvent.click(buttons[1] as HTMLButtonElement));

    await waitFor(() => expect(space.templateLinkRevokes).toEqual(["b1"]));
    await waitFor(() =>
      expect(
        view.container
          .querySelector("[data-bot-template-link]")
          ?.getAttribute("data-bot-template-link"),
      ).toBe("revoked"),
    );
    expect(space.templateLinks.b1?.revoked_at).not.toBeNull();
    const section = element<HTMLElement>(view, "[data-bot-template-link]");
    expect(section.textContent).toContain("Revoked");
    expect(section.querySelector(".bot-template-link__address")).toBeNull();
    expect(section.querySelector(".bot-template-link__qr")).toBeNull();
    expect(view.container.querySelector("[data-bot-share]")).toBeTruthy();

    // Back to the Chat: the Card shares the same status and turns Revoked.
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, "[data-bot-back]")));
    await waitFor(() =>
      expect(templateCard(view).getAttribute("data-bot-template-card")).toBe("revoked"),
    );
    expect(templateCard(view).textContent).toContain("Revoked");
    expect(templateCard(view).querySelector(".bot-template-link__qr")).toBeNull();
    expect(templateCard(view).querySelector(".btn--primary")).toBeNull();
    expect(templateCard(view).textContent).not.toContain("https://pages.example/t/token-1");
  });

  it("never reads or shows a link on a Local or non-serving Space", async () => {
    serveTemplateFiles();
    scoutIsNotPrimary();
    space.templateLinks.b1 = {
      file: FILE,
      url: "https://pages.example/t/token-1",
      published_at: PUBLISHED_AT,
      updated_at: PUBLISHED_AT,
      revoked_at: null,
    };
    space.showBotTemplateCard(referenceOf());
    const view = await openChat();
    await waitFor(() =>
      expect(templateCard(view).getAttribute("data-template-action")).toBe("download"),
    );
    expect(space.templateLinkReads).toEqual([]);
    expect(templateCard(view).getAttribute("data-bot-template-card")).toBe("draft");
    expect(templateCard(view).querySelector(".btn--primary")?.textContent).toBe("Share a copy");
    expect(templateCard(view).querySelector(".bot-template-link")).toBeNull();
    expect(templateCard(view).textContent).not.toContain("Publish");
    expect(templateCard(view).textContent).not.toContain("Update link");
    expect(templateCard(view).textContent).not.toContain("https://pages.example/t/token-1");

    await openBotPanel(view);
    expect(view.container.querySelector("[data-bot-template-link]")).toBeNull();
    expect(view.container.querySelector(".bot-template-link__qr")).toBeNull();
    expect(view.container.textContent).not.toContain("Revoke link");
    expect(view.container.querySelector("[data-bot-share]")).toBeTruthy();
  });

  it("reads status only for Bots the reader owns and never for the Primary Bot", async () => {
    serveTemplateFiles();
    space.extraBots = [space.otherBot, space.sharedBot];
    space.primaryBot = space.otherBot.id;
    await openChat({ bootstrap: { public_pages_enabled: true } });
    await waitFor(() => expect(space.templateLinkReads).toContain("b1"));
    expect(space.templateLinkReads).not.toContain("b4");
    expect(space.templateLinkReads).not.toContain("b2");
    cleanup();

    space.templateLinkReads = [];
    space.extraBots = [];
    space.primaryBot = space.bot.id;
    const primaryView = await openChat({ bootstrap: { public_pages_enabled: true } });
    await waitFor(() => expect(primaryView.container.querySelector("form.composer")).toBeTruthy());
    expect(space.templateLinkReads).toEqual([]);
    // The Primary Bot's Chat shows no link UI for its own card.
    expect(primaryView.container.querySelector("[data-bot-template-link]")).toBeNull();
  });

  it("imports a template from a public link in the New Bot form and opens the new Bot Chat", async () => {
    const { requests } = serveTemplateFiles();
    space.templateFiles[FILE] = JSON.stringify(templateValue);
    space.templateUrlPreviews[TEMPLATE_URL] = { file: FILE };
    const view = await openChat();
    const input = await openLinkNewBot();
    await checkLink(input, TEMPLATE_URL);
    await waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[name="bot_template_name"]')?.value,
      ).toBe("Cart"),
    );
    expect(space.frames.filter((frame) => frame.name === "bot_template_preview")).toEqual([
      { name: "bot_template_preview", args: { url: TEMPLATE_URL } },
    ]);
    expect(requests).toContain(`GET /api/bot-template/files/${FILE}`);
    expect(
      requests.filter((request) => request.startsWith("POST /api/bot-template/files")),
    ).toEqual([]);

    const create = document.querySelector<HTMLButtonElement>(".roster-create__foot .btn--primary");
    if (!create) throw new Error("no Create Bot button");
    await waitFor(() => expect(create.disabled).toBe(false));
    flush(() => fireEvent.click(create));
    await waitFor(() => expect(space.templateImports).toHaveLength(1));
    expect(space.templateImports[0]).toMatchObject({ file: FILE, name: "Cart", plugins: [] });
    expect(space.frames.filter((frame) => frame.name === "bot_template_import")).toEqual([
      { name: "bot_template_import", args: { file: FILE, name: "Cart", plugins: [] } },
    ]);
    await waitFor(() => expect(document.querySelector(".dialog.roster-create")).toBeNull());
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Cart"));
  });

  it("shows a URL failure in the New Bot form without fetching the template bytes", async () => {
    const { requests } = serveTemplateFiles();
    space.templateUrlErrors[TEMPLATE_URL] = {
      code: "not_found",
      message: "This template link is no longer available.",
    };
    await openChat();
    const input = await openLinkNewBot();
    await checkLink(input, TEMPLATE_URL);
    await waitFor(() =>
      expect(document.querySelector("[data-template-error]")?.textContent).toBe(
        "This template link is no longer available.",
      ),
    );
    expect(
      requests.filter((request) => request.startsWith("GET /api/bot-template/files/")),
    ).toEqual([]);
    expect(document.querySelector<HTMLInputElement>('input[name="bot_template_url"]')?.value).toBe(
      TEMPLATE_URL,
    );
    expect(document.querySelector('input[name="bot_template_name"]')).toBeNull();
    expect(formButton("Check link").disabled).toBe(false);
    expect(space.frames.some((frame) => frame.name === "bot_template_import")).toBe(false);
  });

  it("re-curates from the Bot panel and updates the same public URL with the new draft", async () => {
    const files = { [FILE]: templateBytes, [NEW_FILE]: newTemplateBytes };
    const { requests } = serveTemplateFiles({ files, upload: { file: NEW_FILE } });
    scoutIsNotPrimary();
    space.templateFiles[FILE] = JSON.stringify(templateValue);
    space.templateLinks.b1 = {
      file: FILE,
      url: "https://pages.example/t/token-1",
      published_at: PUBLISHED_AT,
      updated_at: PUBLISHED_AT,
      revoked_at: null,
    };
    space.showBotTemplateCard(referenceOf());
    const view = await openChat({ bootstrap: { public_pages_enabled: true } });
    await waitForPublishedCard(view);

    await openBotPanel(view);
    await waitFor(() =>
      expect(
        view.container
          .querySelector("[data-bot-template-link]")
          ?.getAttribute("data-bot-template-link"),
      ).toBe("active"),
    );
    flush(() => fireEvent.click(panelButton(view, "Update template")));
    const prompt = t("bot.template.sharePrompt");
    await waitFor(() => expect(sentTexts()).toContain(prompt));
    expect(sentTexts().filter((text) => text === prompt)).toHaveLength(1);
    expect(view.container.textContent).not.toContain(t("bot.template.shareBlocked"));

    // The Bot stages a new draft with updated contents.
    const newCard = space.showBotTemplateCard(
      referenceOf({
        file: NEW_FILE,
        size: newTemplateBytes.byteLength,
        summary: summaryOf({ description: "Keeps a shopping list and compares prices." }),
      }),
    );
    space.announceCard(newCard);
    await waitFor(() => {
      const cards = [...view.container.querySelectorAll<HTMLElement>("[data-bot-template-card]")];
      expect(cards).toHaveLength(2);
      expect(cards[0]?.getAttribute("data-bot-template-card")).toBe("replaced");
      expect(cards[1]?.getAttribute("data-template-action")).toBe("update");
    });
    const updateCard = [
      ...view.container.querySelectorAll<HTMLElement>("[data-bot-template-card]"),
    ].find((card) => card.getAttribute("data-template-action") === "update");
    if (!updateCard) throw new Error("no Update link card");
    const update = updateCard.querySelector<HTMLButtonElement>(".btn--primary");
    if (!update) throw new Error("no Update link action");
    expect(update.textContent).toBe("Update link");
    flush(() => fireEvent.click(update));

    await waitFor(() => expect(document.querySelector(".bot-template-drawer")).toBeTruthy());
    await waitFor(() =>
      expect(document.querySelector(".bot-share-copy__description")?.textContent).toBe(
        "Keeps a shopping list and compares prices.",
      ),
    );
    await waitFor(() => expect(drawerPrimary().textContent).toBe("Update link"));
    flush(() => fireEvent.click(drawerPrimary()));

    await waitFor(() =>
      expect(space.templateLinkPublishes).toEqual([{ bot: "b1", file: NEW_FILE }]),
    );
    await waitFor(() =>
      expect(
        document.querySelector('.bot-template-drawer [data-template-link="active"]'),
      ).toBeTruthy(),
    );
    // The address stays the same and the active snapshot becomes the new file.
    expect(space.templateLinks.b1?.url).toBe("https://pages.example/t/token-1");
    expect(space.templateLinks.b1?.file).toBe(NEW_FILE);
    await waitFor(() => expect(drawerPrimary().textContent).toBe("Save copy file"));
    expect(requests).toContain(`GET /api/bot-template/files/${NEW_FILE}`);

    await waitFor(() =>
      expect(
        document.querySelector<HTMLButtonElement>(".bot-template-drawer .dialog__close")?.disabled,
      ).toBe(false),
    );
    const close = document.querySelector<HTMLButtonElement>(".bot-template-drawer .dialog__close");
    if (!close) throw new Error("no drawer Close");
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.querySelector(".bot-template-drawer")).toBeNull());
    await waitFor(() => {
      const published = [
        ...view.container.querySelectorAll<HTMLElement>("[data-bot-template-card]"),
      ].find((card) => card.getAttribute("data-bot-template-card") === "published");
      expect(published?.querySelector(".bot-template-link__address")?.textContent).toBe(
        "https://pages.example/t/token-1",
      );
    });

    await openBotPanel(view);
    await waitFor(() =>
      expect(
        view.container
          .querySelector("[data-bot-template-link]")
          ?.getAttribute("data-bot-template-link"),
      ).toBe("active"),
    );
    expect(
      element<HTMLElement>(view, "[data-bot-template-link]").querySelector(
        ".bot-template-link__address",
      )?.textContent,
    ).toBe("https://pages.example/t/token-1");
    expect(space.templateLinks.b1?.file).toBe(NEW_FILE);
  });

  it("sends a curation prompt from the Share sheet once the newest draft is published", async () => {
    serveTemplateFiles();
    scoutIsNotPrimary();
    space.templateLinks.b1 = {
      file: FILE,
      url: "https://pages.example/t/token-1",
      published_at: PUBLISHED_AT,
      updated_at: PUBLISHED_AT,
      revoked_at: null,
    };
    space.showBotTemplateCard(referenceOf());
    const view = await openChat({ bootstrap: { public_pages_enabled: true } });
    await waitForPublishedCard(view);

    await prepareCopyFromShare(view);
    const prompt = t("bot.template.sharePrompt");
    await waitFor(() => expect(sentTexts()).toContain(prompt));
    expect(view.container.textContent).not.toContain(t("bot.template.shareBlocked"));
  });

  it("keeps the curation block while the newest draft is not published", async () => {
    serveTemplateFiles();
    scoutIsNotPrimary();
    space.showBotTemplateCard(referenceOf());
    const view = await openChat({ bootstrap: { public_pages_enabled: true } });
    await waitFor(() =>
      expect(templateCard(view).getAttribute("data-template-action")).toBe("publish"),
    );

    await prepareCopyFromShare(view);
    await waitFor(() =>
      expect(view.container.textContent).toContain(t("bot.template.shareBlocked")),
    );
    expect(sentTexts()).not.toContain(t("bot.template.sharePrompt"));
  });

  it("lets Prepare new copy on a revoked link send a curation prompt and stages an actionable draft", async () => {
    serveTemplateFiles();
    scoutIsNotPrimary();
    space.templateLinks.b1 = {
      file: FILE,
      url: "https://pages.example/t/token-1",
      published_at: PUBLISHED_AT,
      updated_at: "2099-01-01T00:00:00Z",
      revoked_at: "2099-01-01T00:00:00Z",
    };
    space.showBotTemplateCard(referenceOf());
    const view = await openChat({ bootstrap: { public_pages_enabled: true } });
    await waitFor(() =>
      expect(templateCard(view).getAttribute("data-bot-template-card")).toBe("revoked"),
    );

    await openBotPanel(view);
    await waitFor(() =>
      expect(
        view.container
          .querySelector("[data-bot-template-link]")
          ?.getAttribute("data-bot-template-link"),
      ).toBe("revoked"),
    );
    const prepareNew = [
      ...view.container.querySelectorAll<HTMLButtonElement>("[data-bot-template-link] button"),
    ].find((button) => button.textContent === "Prepare new copy");
    if (!prepareNew) throw new Error("no Prepare new copy button");
    flush(() => fireEvent.click(prepareNew));

    const prompt = t("bot.template.sharePrompt");
    await waitFor(() => expect(sentTexts()).toContain(prompt));
    expect(view.container.textContent).not.toContain(t("bot.template.shareBlocked"));
  });
});
