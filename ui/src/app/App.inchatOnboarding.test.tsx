// End-to-end tests for a model-less Primary Bot (Neha) and in-chat model
// onboarding: Roster readiness state, inline Provider connect for Admins and
// Members (Personal Provider auto-binding), unavailable-model recovery with
// history preserved, and mobile first-run entry into Neha's Chat.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { ProtocolError } from "@/shared/api";
import { space } from "@/test/fakeSpace";
import { button, element, mobile, openSettingsSection, renderApp, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function seedPreSetupNeha(ownerId = space.account.id) {
  space.providers = [];
  space.models = [];
  space.vendors = [
    {
      id: "openai",
      name: "OpenAI",
      npm: "@ai-sdk/openai",
      protocol: "openai_responses",
      selectable: true,
      api: "https://api.openai.com/v1",
      env: ["OPENAI_API_KEY"],
      doc: "https://platform.openai.com/api-keys",
      model_count: 10,
    },
    {
      id: "anthropic",
      name: "Anthropic",
      npm: "@ai-sdk/anthropic",
      protocol: "anthropic_messages",
      selectable: true,
      api: "https://api.anthropic.com/v1",
      env: ["ANTHROPIC_API_KEY"],
      doc: "https://console.anthropic.com",
      model_count: 5,
    },
  ];
  space.bot.name = "Neha";
  space.bot.owner = ownerId;
  space.bot.model = null;
  space.bot.access = { kind: "owner_only" };
  const baseChat = space.chats[0];
  if (!baseChat) throw new Error("expected default fake chat");
  space.chats = [
    {
      ...baseChat,
      bot: space.bot.id,
      bot_name: "Neha",
      bot_usable: true,
    },
  ];
  space.messages = [];
  space.primaryBot = space.bot.id;
  space.primaryBotInitialized = true;
}

describe("In-chat Primary Bot onboarding", () => {
  it("opens Neha's Chat directly on first run and unlocks in place after Admin connects a Provider", async () => {
    seedPreSetupNeha();
    const view = renderApp();

    // Lands directly in Neha's real Chat.
    await waitFor(() =>
      expect(element(view, '[data-chat-onboarding="needs_setup"]').textContent).toContain(
        "Hi, I'm Neha. I don't have a model yet.",
      ),
    );
    // Roster marks Neha with Needs a model while keeping the Primary badge.
    const nehaRow = element(view, `[data-bot-row="${space.bot.id}"]`);
    expect(nehaRow.textContent).toContain("Neha");
    expect(nehaRow.textContent).toContain("Primary");
    expect(nehaRow.textContent).toContain("Needs a model");

    // Composer stays visible in place but locked with the calm placeholder.
    const composerInput = element<HTMLTextAreaElement>(view, ".composer__input");
    expect(composerInput.disabled).toBe(true);
    expect(composerInput.placeholder).toBe("Connect a model and Neha is ready to work.");
    expect(element<HTMLButtonElement>(view, ".composer__send").disabled).toBe(true);

    // Connect a catalog Provider inline inside Neha's Chat.
    await waitFor(() =>
      expect(view.container.querySelector(".provider-catalog__card")).toBeTruthy(),
    );
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".provider-catalog__card")));
    const keyInput = await waitFor(() => element<HTMLInputElement>(view, 'input[name="api_key"]'));
    flush(() => fireEvent.input(keyInput, { target: { value: "sk-live-inchat" } }));
    flush(() => fireEvent.click(button(view, "Connect Provider")));

    // Unlocks in place without remounting or leaving Neha's Chat: onboarding
    // clears to the brief ready confirmation, Roster state clears, and the
    // real composer unlocks and focuses immediately.
    await waitFor(() => {
      expect(view.container.querySelector("[data-chat-onboarding]")).toBeNull();
      expect(element<HTMLTextAreaElement>(view, ".composer__input").disabled).toBe(false);
    });
    expect(view.container.textContent).toContain("Model connected — we're ready to chat.");
    expect(element(view, `[data-bot-row="${space.bot.id}"]`).textContent).not.toContain(
      "Needs a model",
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(element<HTMLTextAreaElement>(view, ".composer__input")),
    );
  });

  it("lets a Member connect a Personal Provider inside Neha's Chat and auto-binds it to unlock Neha", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.allowPersonalProviders = true;
    seedPreSetupNeha();

    const view = renderApp();
    await waitFor(() =>
      expect(element(view, '[data-chat-onboarding="needs_setup"]').textContent).toContain(
        "Ask the Space Admin to connect a Provider",
      ),
    );
    expect(element<HTMLTextAreaElement>(view, ".composer__input").disabled).toBe(true);

    // Expand the Personal Provider connect flow.
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(view, "[data-onboarding-personal-toggle]")),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".provider-catalog__card")).toBeTruthy(),
    );
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".provider-catalog__card")));
    const keyInput = await waitFor(() => element<HTMLInputElement>(view, 'input[name="api_key"]'));
    flush(() => fireEvent.input(keyInput, { target: { value: "sk-personal-member" } }));
    flush(() => fireEvent.click(button(view, "Connect Provider")));

    // Provider is recorded as personal AND Neha is updated with its default Model.
    await waitFor(() => {
      expect(element<HTMLTextAreaElement>(view, ".composer__input").disabled).toBe(false);
    });
    expect(space.providers.some((provider) => provider.scope === "personal")).toBe(true);
    expect(
      space.updates.some(
        (update) => update.bot === space.bot.id && typeof update.model === "string",
      ),
    ).toBe(true);
    expect(view.container.querySelector("[data-chat-onboarding]")).toBeNull();
  });

  it("preserves history and shows Choose model on the composer when another Model is ready", async () => {
    seedPreSetupNeha();
    space.providers = [
      {
        id: "p-paused",
        protocol: "chat_completions",
        base_url: "https://api.openai.com/v1",
        vendor: "openai",
        enabled: false,
        scope: "space",
      },
      {
        id: "p-active",
        protocol: "anthropic_messages",
        base_url: "https://api.anthropic.com/v1",
        vendor: "anthropic",
        enabled: true,
        scope: "space",
      },
    ];
    space.models = [
      {
        id: "m-paused",
        provider: "p-paused",
        name: "gpt-4o",
        display_name: "GPT-4o",
        context_limit: 128_000,
        max_output: 16_384,
        reads_images: true,
        thinks: false,
        tools: true,
        thinking: null,
        thinking_levels: [],
        is_default: true,
        scope: "space",
      },
      {
        id: "m-ready",
        provider: "p-active",
        name: "claude-sonnet",
        display_name: "Claude Sonnet",
        context_limit: 200_000,
        max_output: 16_384,
        reads_images: true,
        thinks: false,
        tools: true,
        thinking: null,
        thinking_levels: [],
        is_default: false,
        scope: "space",
      },
    ];
    const chatId = space.chats[0]?.id ?? "h1";
    space.messages = [
      {
        id: "msg-1",
        chat: chatId,
        author: { kind: "user", id: space.account.id },
        acting: null,
        text: "Earlier conversation stays readable",
        file: null,
        at: "2026-01-01T10:00:00.000Z",
        seq: "1",
        run: null,
      },
    ];

    const view = renderApp();
    // Message history stays intact, and the timeline adds no card or second
    // action: the composer's capsule is the one way forward.
    await waitFor(() =>
      expect(view.container.textContent).toContain("Earlier conversation stays readable"),
    );
    expect(view.container.querySelector('[data-chat-onboarding="model_unavailable"]')).toBeNull();
    expect(view.container.querySelector("[data-onboarding-switch-model]")).toBeNull();
    expect(view.container.querySelector("[data-onboarding-open-models]")).toBeNull();
    expect(element(view, `[data-bot-row="${space.bot.id}"]`).textContent).toContain(
      "Model unavailable",
    );
    await waitFor(() => {
      const trigger = view.container.querySelector<HTMLButtonElement>(".bot-model__trigger");
      expect(trigger?.getAttribute("aria-label")).toBe("Choose model");
    });
    // The draft stays editable while the Model list is still unusable.
    const input = element<HTMLTextAreaElement>(view, ".composer__input");
    expect(input.disabled).toBe(false);
    // The capsule opens the chooser, which offers the usable Space Model and
    // leaves out the paused Provider's Model.
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".bot-model__trigger")));
    const picker = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".bot-model__picker");
      expect(found).toBeTruthy();
      return found as HTMLElement;
    });
    expect(picker.textContent).toContain("Claude Sonnet");
    expect(picker.textContent).not.toContain("GPT-4o");
  });

  it("opens Neha's Chat directly on mobile first run and lets Back return to Roster", async () => {
    mobile();
    history.replaceState(null, "", "/");
    seedPreSetupNeha();

    const view = renderApp();
    await waitFor(() => expect(element(view, '[data-chat-onboarding="needs_setup"]')).toBeTruthy());
    expect(element<HTMLTextAreaElement>(view, ".composer__input").disabled).toBe(true);

    // Back returns to Roster, where Neha shows Primary + Needs a model.
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__back")));
    await waitFor(() => {
      const nehaRow = element(view, `[data-bot-row="${space.bot.id}"]`);
      expect(nehaRow.textContent).toContain("Needs a model");
    });
  });

  it("guides a non-admin with no shared model to the Space Admin instead of a dead end", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.allowPersonalProviders = true;
    seedPreSetupNeha();
    // A Bot shared with the Member (not privately owned) cannot switch to a
    // Personal Model, and the only Model visible is Personal while the Space
    // has no shared default.
    space.bot.access = { kind: "named", users: [space.account.id] };
    space.providers = [
      {
        id: "p-personal",
        protocol: "chat_completions",
        base_url: "https://api.openai.com/v1",
        vendor: "openai",
        enabled: true,
        scope: "personal",
      },
    ];
    space.models = [
      {
        id: "m-personal",
        provider: "p-personal",
        name: "gpt-4o",
        display_name: "GPT-4o",
        context_limit: 128_000,
        max_output: 16_384,
        reads_images: true,
        thinks: false,
        tools: true,
        thinking: null,
        thinking_levels: [],
        is_default: true,
        scope: "personal",
      },
    ];

    const view = renderApp();
    await waitFor(() =>
      expect(element(view, '[data-chat-onboarding="model_unavailable"]').textContent).toContain(
        "Ask the Space Admin to configure a shared model.",
      ),
    );
    expect(view.container.querySelector("[data-onboarding-switch-model]")).toBeNull();
    expect(view.container.querySelector("[data-onboarding-open-models]")).toBeNull();
    expect(element<HTMLTextAreaElement>(view, ".composer__input").disabled).toBe(true);
  });

  it("hides personal Provider onboarding when Space policy disables Personal Providers", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.allowPersonalProviders = false;
    seedPreSetupNeha();

    const view = renderApp();
    await waitFor(() =>
      expect(element(view, '[data-chat-onboarding="needs_setup"]').textContent).toContain(
        "Ask the Space Admin to connect a Provider",
      ),
    );
    expect(view.container.querySelector("[data-onboarding-personal-toggle]")).toBeNull();
  });

  it("renders a single error alert when an inline Provider connect fails", async () => {
    seedPreSetupNeha();
    space.refuse.provider_connect = new ProtocolError("invalid_argument", "invalid API key");

    const view = renderApp();
    await waitFor(() =>
      expect(view.container.querySelector(".provider-catalog__card")).toBeTruthy(),
    );
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".provider-catalog__card")));
    const keyInput = await waitFor(() => element<HTMLInputElement>(view, 'input[name="api_key"]'));
    flush(() => fireEvent.input(keyInput, { target: { value: "sk-bad" } }));
    flush(() => fireEvent.click(button(view, "Connect Provider")));

    await waitFor(() => {
      const alerts = view.container.querySelectorAll('[role="alert"]');
      expect(alerts.length).toBe(1);
      expect(alerts[0]?.textContent).toContain("invalid API key");
    });
  });

  it("does not steal focus into the composer when a Provider connects while Settings is open", async () => {
    seedPreSetupNeha();
    const view = renderApp();
    await waitFor(() => expect(element(view, '[data-chat-onboarding="needs_setup"]')).toBeTruthy());

    // Open Settings → Models so a [role="dialog"] is active over the mounted Chat.
    await openSettingsSection(view, "Models");

    // Pick OpenAI inside Settings → Models and connect while the dialog stays open.
    await waitFor(() => expect(button(view, "Add Provider").disabled).toBe(false));
    flush(() => fireEvent.click(button(view, "Add Provider")));
    const openaiCard = await waitFor(() => {
      const btn = Array.from(
        document.querySelectorAll<HTMLButtonElement>('[role="dialog"] button'),
      ).find((candidate) => candidate.textContent?.includes("OpenAI"));
      expect(btn).toBeTruthy();
      return btn as HTMLButtonElement;
    });
    flush(() => fireEvent.click(openaiCard));
    const keyInput = await waitFor(() => {
      const input = document.querySelector<HTMLInputElement>(
        '[role="dialog"] input[name="api_key"]',
      );
      expect(input).toBeTruthy();
      return input as HTMLInputElement;
    });
    flush(() => fireEvent.input(keyInput, { target: { value: "sk-from-settings" } }));
    const connectBtn = await waitFor(() => {
      const btn = document.querySelector<HTMLButtonElement>(
        '[role="dialog"] .provider-connect__actions button[type="submit"]',
      );
      expect(btn).toBeTruthy();
      expect(btn?.disabled).toBe(false);
      return btn as HTMLButtonElement;
    });
    flush(() => fireEvent.click(connectBtn));
    await waitFor(() => expect(space.connects.length).toBe(1));

    // Composer unlocks behind Settings, but focus stays out of the Chat composer.
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, ".composer__input").disabled).toBe(false),
    );
    expect(document.activeElement).not.toBe(element<HTMLTextAreaElement>(view, ".composer__input"));
  });
});
