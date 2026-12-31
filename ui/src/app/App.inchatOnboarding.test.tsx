// End-to-end tests for a model-less Primary Bot (Neha) and in-chat model
// onboarding: Roster readiness state, inline Provider connect for Admins and
// Members (Personal Provider auto-binding), unavailable-model recovery with
// history preserved, and mobile first-run entry into Neha's Chat.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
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

    // Lands directly in Neha's real Chat on the centred welcome card.
    await waitFor(() => {
      const card = element(view, '[data-chat-onboarding="needs_setup"]');
      expect(card.classList.contains("chat-onboarding--welcome")).toBe(true);
      expect(card.classList.contains("chat-onboarding--empty")).toBe(true);
      expect(card.textContent).toContain("Hi, I'm Neha");
      expect(card.textContent).toContain("Connect a model and we can start chatting.");
      expect(card.querySelector(".chat-welcome__avatar .bav")).toBeTruthy();
    });
    // Roster marks Neha with the model-not-ready line while keeping the Primary badge.
    const nehaRow = element(view, `[data-bot-row="${space.bot.id}"]`);
    expect(nehaRow.textContent).toContain("Neha");
    expect(nehaRow.textContent).toContain("Primary");
    expect(nehaRow.textContent).toContain(t("chat.onboarding.resumeTitle"));

    // The welcome card owns the room of the blocked composer: no unusable
    // message box is rendered before a Model is ready.
    expect(view.container.querySelector(".composer__input")).toBeNull();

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
    // The ready Chat keeps the Bot's name and question and adds the brief
    // status line instead of replacing the greeting with it.
    expect(element(view, ".chat__empty h2").textContent).toBe("Hi, I'm Neha");
    expect(element(view, ".chat__empty-greeting").textContent).toBe(
      "What would you like me to help with today?",
    );
    expect(element(view, ".chat__empty-ready").textContent).toBe(
      "Model connected — we're ready to chat.",
    );
    expect(element(view, `[data-bot-row="${space.bot.id}"]`).textContent).not.toContain(
      t("chat.onboarding.resumeTitle"),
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
        "This Space doesn't have a model yet. Ask a Space Admin to connect one.",
      ),
    );
    // The personal-model step says plainly that it only serves this Bot's
    // private Chat, and no Admin settings exit appears to a Member.
    expect(element(view, ".chat-onboarding__personal-hint").textContent).toBe(
      "Personal models are only for your own Chat with this Bot.",
    );
    expect(view.container.querySelector("[data-onboarding-open-models]")).toBeNull();
    expect(view.container.querySelector(".composer__input")).toBeNull();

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
      t("chat.onboarding.resumeTitle"),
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
    expect(view.container.querySelector(".composer__input")).toBeNull();
    // The phone moves the welcome card's language choice into the header as a
    // globe; changing it keeps focus on the same control.
    const locale = element<HTMLSelectElement>(view, ".chat__head select.locale-switch__select");
    expect(locale.getAttribute("aria-label")).toBe("Language");
    locale.focus();
    flush(() => fireEvent.change(locale, { target: { value: "zh-CN" } }));
    expect(locale.value).toBe("zh-CN");
    expect(document.activeElement).toBe(locale);
    expect(view.container.textContent).toContain("你好，我是 Neha");
    flush(() => setLocale("en-US"));

    // Back returns to Roster, where Neha shows Primary + the model-not-ready line.
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".chat__back")));
    await waitFor(() => {
      const nehaRow = element(view, `[data-bot-row="${space.bot.id}"]`);
      expect(nehaRow.textContent).toContain(t("chat.onboarding.resumeTitle"));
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
        "This Space doesn't have a model yet. Ask a Space Admin to connect one.",
      ),
    );
    expect(view.container.querySelector("[data-onboarding-personal-toggle]")).toBeNull();
    expect(view.container.querySelector("[data-onboarding-open-models]")).toBeNull();
    expect(view.container.querySelector("[data-onboarding-recheck]")).toBeTruthy();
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
      expect(alerts[0]?.textContent).not.toContain("sk-bad");
    });
    // The failed attempt stays on its step with the key the reader typed so
    // the next press reconnects without retyping the secret.
    expect(keyInput.value).toBe("sk-bad");
  });

  it("does not steal focus into the composer when a Provider connects while Settings is open", async () => {
    seedPreSetupNeha();
    const view = renderApp();
    await waitFor(() => expect(element(view, '[data-chat-onboarding="needs_setup"]')).toBeTruthy());

    // Open Settings → Models so a [role="dialog"] is active over the mounted Chat.
    await openSettingsSection(view, "Models");

    // Empty settings go straight to the directory. The Chat below also offers
    // the same vendor, so make the connection from inside Settings.
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    const openaiCard = await waitFor(() => {
      const btn = Array.from(
        document.querySelectorAll<HTMLButtonElement>(".settings .model-add button:enabled"),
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

  it("re-reads the workspace from Check again and unlocks the same Chat in place", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.allowPersonalProviders = false;
    seedPreSetupNeha();
    const view = renderApp();
    await waitFor(() => expect(element(view, '[data-chat-onboarding="needs_setup"]')).toBeTruthy());
    const reads = (name: string) => space.frames.filter((frame) => frame.name === name).length;
    const providerReads = reads("provider_list");
    const modelReads = reads("model_list");
    const chatReads = reads("chat_read");
    // Another client has already connected a shared Provider with a default
    // Model; this client has not heard about it yet.
    space.providers = [
      {
        id: "p-shared",
        protocol: "chat_completions",
        base_url: "https://api.openai.com/v1",
        vendor: "openai",
        enabled: true,
        scope: "space",
      },
    ];
    space.models = [
      {
        id: "m-shared",
        provider: "p-shared",
        name: "gpt-4o",
        display_name: "GPT-4o",
        context_limit: 128_000,
        max_output: 16_384,
        reads_images: false,
        thinks: false,
        tools: true,
        thinking: null,
        thinking_levels: [],
        is_default: true,
        scope: "space",
      },
    ];
    const release = space.holdCommand("provider_list");
    const recheck = element<HTMLButtonElement>(view, "[data-onboarding-recheck]");
    flush(() => fireEvent.click(recheck));
    // The Models read leaves at once; the Providers read is held, and the
    // control refuses a second press while the first read is in flight.
    await waitFor(() => expect(reads("model_list")).toBe(modelReads + 1));
    expect(recheck.disabled).toBe(true);
    flush(() => fireEvent.click(recheck));
    await Promise.resolve();
    expect(reads("model_list")).toBe(modelReads + 1);
    release();
    await waitFor(() => expect(view.container.querySelector("[data-chat-onboarding]")).toBeNull());
    await waitFor(() =>
      expect(element<HTMLTextAreaElement>(view, ".composer__input").disabled).toBe(false),
    );
    expect(reads("provider_list")).toBe(providerReads + 1);
    expect(reads("model_list")).toBe(modelReads + 1);
    // The read lands in the open Chat: the Conversation is not reopened.
    expect(reads("chat_read")).toBe(chatReads);
    expect(element(view, ".chat__empty-ready").textContent).toBe(
      "Model connected — we're ready to chat.",
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(element<HTMLTextAreaElement>(view, ".composer__input")),
    );
  });

  it("shows why Check again failed and keeps the form for the retry", async () => {
    seedPreSetupNeha();
    const view = renderApp();
    await waitFor(() =>
      expect(view.container.querySelector(".provider-catalog__card")).toBeTruthy(),
    );
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".provider-catalog__card")));
    const keyInput = await waitFor(() => element<HTMLInputElement>(view, 'input[name="api_key"]'));
    flush(() => fireEvent.input(keyInput, { target: { value: "sk-keep-in-form" } }));

    space.refuse.provider_list = new Error("read failed");
    try {
      flush(() => fireEvent.click(element<HTMLButtonElement>(view, "[data-onboarding-recheck]")));
      const alert = await waitFor(() => element(view, '.chat-welcome [role="alert"]'));
      expect(alert.textContent).toContain("The Space cannot complete this request.");
      expect(alert.textContent).not.toContain("sk-keep-in-form");
      // The failed read must not claim the Space has no Model before it has
      // read the lists; the banner owns the reason instead.
      expect(view.container.querySelector(".chat-welcome__copy")).toBeNull();
      // The form stays mounted behind the failure, so the typed key survives.
      expect(element<HTMLInputElement>(view, 'input[name="api_key"]').value).toBe(
        "sk-keep-in-form",
      );
      expect(element(view, ".chat-onboarding__flow").hasAttribute("hidden")).toBe(true);

      space.refuse = {};
      const retry = await waitFor(() => {
        const found = element<HTMLButtonElement>(view, ".chat-welcome .banner__retry");
        expect(found.disabled).toBe(false);
        expect(document.activeElement).toBe(found);
        return found;
      });
      flush(() => fireEvent.click(retry));
      await waitFor(() =>
        expect(view.container.querySelector('.chat-welcome [role="alert"]')).toBeNull(),
      );
      expect(element(view, ".chat-welcome__copy").textContent).toBe(
        "Connect a model and we can start chatting.",
      );
      expect(element<HTMLInputElement>(view, 'input[name="api_key"]').value).toBe(
        "sk-keep-in-form",
      );
      expect(element(view, ".chat-onboarding__flow").hasAttribute("hidden")).toBe(false);
      await waitFor(() =>
        expect(document.activeElement).toBe(
          element<HTMLButtonElement>(view, "[data-onboarding-recheck]"),
        ),
      );
    } finally {
      space.refuse = {};
    }
  });

  it("refreshes quota_status from Check again and unlocks a zero-credit paid Deployment Space in place (J4)", async () => {
    seedPreSetupNeha();
    space.providers = [
      {
        id: "dep-1",
        name: "Hosted OpenAI",
        protocol: "openai_responses",
        base_url: "https://dep.example/v1",
        vendor: null,
        scope: "deployment",
      },
    ];
    space.models = [
      {
        id: "dm-paid",
        provider: "dep-1",
        name: "gpt-4o",
        display_name: "GPT-4o",
        context_limit: 128_000,
        max_output: 16_384,
        reads_images: false,
        thinks: false,
        tools: true,
        thinking: null,
        thinking_levels: [],
        is_default: false,
        scope: "deployment",
        pricing: { input: 2_500_000, output: 10_000_000 },
      },
    ];
    space.deploymentCredit = {
      granted_micro_usd: 0,
      spent_micro_usd: 0,
      compute_spent_micro_usd: 0,
      model_spent_micro_usd: 0,
      remaining_micro_usd: 0,
      low_credit: false,
      exhausted: true,
      suspended: false,
      global_paused: false,
    };

    const view = renderApp();
    // Opens welcome card directly with the BYOK form open and NO top quota banner.
    await waitFor(() => expect(view.getByText(/Or add Account Credits/i)).toBeTruthy());
    expect(view.queryByRole("button", { name: "Dismiss" })).toBeNull();
    expect(view.getByRole("button", { name: "Check again" })).toBeTruthy();

    // Operator grants credits in Console; user returns and clicks Check again.
    const quotaReadsBefore = space.asked.filter((name) => name === "quota_status").length;
    space.deploymentCredit = {
      ...space.deploymentCredit,
      granted_micro_usd: 5_000_000,
      remaining_micro_usd: 5_000_000,
      exhausted: false,
    };
    space.models = [{ ...space.models[0]!, is_default: true }];

    flush(() => fireEvent.click(view.getByRole("button", { name: "Check again" })));

    await waitFor(() =>
      expect(space.asked.filter((name) => name === "quota_status").length).toBeGreaterThan(
        quotaReadsBefore,
      ),
    );
    await waitFor(() => expect(view.getByRole("textbox")).toBeTruthy());
    expect(view.queryByText(/Or add Account Credits/i)).toBeNull();
  });
});
