import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Bot,
  CatalogPreview,
  CatalogVendor,
  Commands,
  Computer,
  Model,
  PreviewModel,
  Provider,
  ThinkingLevel,
  User,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { deploymentConfigOf, hostAccountOf } from "@/test/builders";
import { createFakeSpace, type FakeSpace } from "@/test/fakeSpace";
import { drain, stubApi } from "@/test/view";
import type { SettingsSection } from "../model/route";
import { emptySettingsState, type SettingsState } from "../model/store";
import SettingsPage from "./SettingsPage";

function sends(...levels: ThinkingLevel[]): Model["thinking"] {
  return {
    levels: levels.map((level) => ({ level, api: level === "off" ? null : level })),
  };
}

const thinker: Model = {
  id: "m1",
  provider: "v1",
  name: "Atlas",
  context_limit: 400_000,
  max_output: 128_000,
  reads_images: true,
  thinks: true,
  tools: true,
  is_default: true,
  thinking: sends("minimal", "medium", "high"),
  thinking_levels: ["minimal", "medium", "high"],
};

const plain: Model = {
  id: "m3",
  provider: "v1",
  name: "Atlas plain",
  context_limit: 200_000,
  max_output: 16_000,
  reads_images: false,
  thinks: false,
  tools: true,
  is_default: false,
  thinking: null,
  thinking_levels: [],
};

const openaiVendor: CatalogVendor = {
  id: "openai",
  name: "OpenAI",
  protocol: "openai_responses",
  selectable: true,
  api: "https://api.openai.com/v1",
  npm: "@ai-sdk/openai",
  env: ["OPENAI_API_KEY"],
  doc: null,
  model_count: 12,
};

function previewModel(overrides: Partial<PreviewModel> = {}): PreviewModel {
  return {
    name: "Atlas",
    display_name: "Atlas Pro",
    context_limit: 400_000,
    max_output: 128_000,
    reads_images: true,
    thinks: true,
    tools: true,
    thinking: sends("low", "high"),
    thinking_levels: ["low", "high"],
    source: { kind: "catalog", vendor: "openai", model: "Atlas" },
    release_date: "2026-01-01",
    ...overrides,
  };
}

function openaiPreview(): CatalogPreview {
  return {
    vendor: "openai",
    protocol: "openai_responses",
    base_url: "https://api.openai.com/v1",
    default_model: "Atlas",
    models: [previewModel()],
  };
}

async function mountModelsSettings(setup?: (space: FakeSpace) => void) {
  const { space, createCommands } = createFakeSpace();
  space.reset();
  setup?.(space);
  stubApi({ space });
  const typedCommands = createCommands() as unknown as Commands;

  const [state, setState] = createStore<SettingsState>({
    ...emptySettingsState(),
    deployment: deploymentConfigOf({
      account: hostAccountOf({
        id: space.account.id,
        display_name: space.account.display_name,
      }),
    }),
  });
  const [account, setAccount] = createSignal(space.account);
  const [shell, setShell] = createStore<{ providers: Provider[]; models: Model[] }>({
    providers: space.providers,
    models: space.models,
  });
  const chat: { computers: Computer[]; bots: Bot[]; users: User[] } = {
    computers: [space.computer],
    bots: [space.bot],
    users: space.users,
  };
  const [section, setSection] = createSignal<SettingsSection | null>("models");

  const view = render(() => (
    <SettingsPage
      commands={typedCommands}
      state={state}
      setState={setState}
      account={account}
      setAccount={setAccount}
      chat={chat}
      shell={shell}
      setComputers={(computers) => {
        chat.computers = computers;
      }}
      readComputers={async () => chat.computers}
      setProvidersModels={(providers, models) => {
        setShell((draft) => {
          draft.providers = providers;
          draft.models = models;
        });
      }}
      refreshVault={async () => "ready"}
      computerEvents={() => 0}
      ruleEvents={() => 0}
      open={() => true}
      section={section}
      mobile={() => false}
      onSection={setSection}
      onClose={() => {}}
      requestAccountFocus={() => {}}
      vaultPanel={() => null}
      onOpenDesktop={() => {}}
      onSessionExpired={() => {}}
      onLeaveSpace={() => {}}
      onEnterDeviceCode={() => {}}
      signOut={() => {}}
      signOutEverywhere={async () => true}
      spaceMuted={false}
      onSpaceMuted={async () => true}
      loadMutes={async () => {}}
      readInFlightMode={async () => {}}
      writeInFlightMode={async () => {}}
      readApprovalMode={async () => {}}
      writeApprovalMode={async () => {}}
      writeReviewModel={async () => {}}
      soloLocal={false}
      memberCount={space.users.length}
      hostIdentity={null}
      onHostIdentityChange={() => {}}
      lockedOutIfSignedOut={false}
    />
  ));

  const settingsDialog = await waitFor(() => within(document.body).getByRole("dialog"));
  await waitFor(() => expect(state.providersStatus).toBe("ready"));
  await waitFor(() => expect(settingsDialog.getAttribute("aria-busy")).toBe("false"));
  return { view, space, settingsDialog };
}

function providerCard(root: ParentNode, name: string): HTMLElement {
  const card = Array.from(root.querySelectorAll<HTMLElement>("[data-provider]")).find((known) =>
    known.textContent?.includes(name),
  );
  if (!card) throw new Error(`no ${name} Provider card`);
  return card;
}

function openProvider(root: ParentNode, name: string): HTMLElement {
  const card = providerCard(root, name);
  const toggle = card.querySelector<HTMLButtonElement>("[data-provider-toggle]");
  if (!toggle) throw new Error(`no toggle on ${name} Provider card`);
  if (toggle.getAttribute("aria-expanded") !== "true") {
    flush(() => fireEvent.click(toggle));
  }
  return card;
}

function configDialog(): HTMLElement {
  const dialogs = Array.from(document.querySelectorAll<HTMLElement>('[role="dialog"]'));
  const found = dialogs.find(
    (dialog) =>
      dialog.querySelector('[name="model_context_limit"]') !== null ||
      dialog.querySelector('[name="model_tools"]') !== null ||
      dialog.querySelector('[name^="thinking_"]') !== null ||
      within(dialog).queryByRole("button", { name: "Save" }) !== null,
  );
  if (!found) throw new Error("no Model configuration dialog");
  return found;
}

function hasConfigDialog(): boolean {
  try {
    configDialog();
    return true;
  } catch {
    return false;
  }
}

function openModelConfig(root: ParentNode, name: string): HTMLElement {
  const btn = within(root as HTMLElement).getByRole<HTMLButtonElement>("button", {
    name: `Configure ${name}`,
  });
  flush(() => fireEvent.click(btn));
  return configDialog();
}

function configField<T extends HTMLElement>(name: string): T {
  const found = configDialog().querySelector<T>(`[name="${name}"]`);
  if (!found) throw new Error(`no [name="${name}"] in Model configuration dialog`);
  return found;
}

function configType(name: string, value: string) {
  flush();
  fireEvent.input(configField<HTMLInputElement>(name), { target: { value } });
  flush();
}

function configButton(label: string): HTMLButtonElement {
  const found = Array.from(configDialog().querySelectorAll<HTMLButtonElement>("button")).find(
    (known) =>
      known.textContent?.trim() === label ||
      known.getAttribute("aria-label")?.trim() === label ||
      Boolean(known.getAttribute("aria-label")?.startsWith(`${label} `)),
  );
  if (!found) throw new Error(`no ${label} button in Model configuration dialog`);
  return found;
}

function configSave() {
  flush(() => fireEvent.click(configButton("Save")));
}

beforeAll(() => setLocale("en-US"));
beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  forgetShortcutLayers();
});

describe("ModelConfigDialog specs and thinking mapping slice", () => {
  it("overrides and resets one Model field without changing the others", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.vendors = [openaiVendor];
      s.catalogPreviews.openai = openaiPreview();
      s.providers = [
        {
          id: "v1",
          protocol: "openai_responses",
          base_url: "https://api.openai.com/v1",
          vendor: "openai",
        },
      ];
      s.models = [
        {
          ...thinker,
          source: { kind: "catalog", vendor: "openai", model: "Atlas" },
          display_name: "Atlas Pro",
        },
      ];
    });

    const card = openProvider(settingsDialog, "OpenAI");
    expect(card.textContent).toContain("Atlas Pro");
    expect(card.textContent).toContain("400K");
    expect(card.textContent).toContain("default");

    openModelConfig(settingsDialog, "Atlas Pro");
    expect(configField<HTMLInputElement>("model_context_limit").value).toBe("400000");
    expect(within(configDialog()).queryByRole("button", { name: /^Reset / })).toBeNull();
    configType("model_context_limit", "256000");
    configSave();
    await waitFor(() => expect(space.modelSets).toHaveLength(1));
    expect(space.modelSets[0]).toEqual({
      model: "m1",
      overrides: { context_limit: 256_000 },
    });
    expect(space.models[0]?.max_output).toBe(128_000);

    await waitFor(() => expect(hasConfigDialog()).toBe(false));
    await waitFor(() => expect(settingsDialog.getAttribute("aria-busy")).toBe("false"));
    // The Provider stays expanded after applying an override.
    await waitFor(() =>
      expect(providerCard(settingsDialog, "OpenAI").textContent).toContain("256K"),
    );

    openModelConfig(settingsDialog, "Atlas Pro");
    const reset = configButton("Reset");
    flush(() => fireEvent.click(reset));
    expect(reset.getAttribute("aria-pressed")).toBe("true");
    expect(configField<HTMLInputElement>("model_context_limit").disabled).toBe(true);
    configSave();
    await waitFor(() => expect(space.modelResets).toHaveLength(1));
    expect(space.modelResets[0]).toEqual({ model: "m1", fields: ["context_limit"] });
    await waitFor(() => expect(space.models[0]?.context_limit).toBe(400_000));
  });

  it("keeps the default Model's tools switch on", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [
        { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
      ];
      s.models = [thinker];
    });
    openProvider(settingsDialog, "manual");
    openModelConfig(settingsDialog, "Atlas");

    const tools = configField<HTMLInputElement>("model_tools");
    expect(tools.disabled).toBe(true);
    expect(tools.checked).toBe(true);
    expect(configDialog().textContent).toContain(
      "The default Model must call tools, so this option stays on.",
    );
    configSave();
    await drain();
    expect(space.modelSets).toEqual([]);
    expect(space.modelResets).toEqual([]);
  });

  it("sends a disabled thinking override and resets it to inheritance", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [
        { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
      ];
      s.models = [thinker];
    });
    openProvider(settingsDialog, "manual");
    openModelConfig(settingsDialog, "Atlas");
    flush(() => fireEvent.click(configButton("Thinking level")));
    flush(() => fireEvent.click(configButton("Send nothing")));
    configSave();

    await waitFor(() => expect(space.modelSets).toHaveLength(1));
    expect(space.modelSets[0]).toEqual({
      model: "m1",
      overrides: { thinking: { mode: "disabled" } },
    });
    await waitFor(() => expect(space.models[0]?.thinking).toBeNull());
    await waitFor(() => expect(hasConfigDialog()).toBe(false));
    await waitFor(() => expect(settingsDialog.getAttribute("aria-busy")).toBe("false"));

    const card = openProvider(settingsDialog, "manual");
    await waitFor(() => expect(within(card).getByText("Atlas")).toBeTruthy());
    openModelConfig(settingsDialog, "Atlas");
    flush(() => fireEvent.click(configButton("Thinking level")));
    await waitFor(() => expect(configButton("Reset")).toBeTruthy());
    flush(() => fireEvent.click(configButton("Reset")));
    configSave();
    await waitFor(() => expect(space.modelResets).toEqual([{ model: "m1", fields: ["thinking"] }]));
  });

  it("saves exactly the levels a mapping offers", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [
        { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
      ];
      s.models = [
        {
          ...thinker,
          thinking: sends("low", "high"),
          thinking_levels: ["low", "high"],
        },
      ];
    });
    openProvider(settingsDialog, "manual");
    openModelConfig(settingsDialog, "Atlas");
    flush(() => fireEvent.click(configButton("Thinking level")));
    flush(() => fireEvent.click(configButton("Custom")));
    await waitFor(() =>
      expect(configField<HTMLInputElement>("thinking_offered_low").checked).toBe(true),
    );
    expect(configField<HTMLInputElement>("thinking_offered_high").checked).toBe(true);
    for (const level of ["off", "minimal", "medium", "max"]) {
      expect(configField<HTMLInputElement>(`thinking_offered_${level}`).checked).toBe(false);
    }

    configType("thinking_api_high", "xhigh");
    configSave();
    await waitFor(() =>
      expect(space.frames.some((frame) => frame.name === "model_set")).toBe(true),
    );
    const call = space.frames.find((frame) => frame.name === "model_set");
    expect(call?.args).toEqual({
      model: "m1",
      overrides: {
        thinking: {
          mode: "mapping",
          levels: [
            { level: "low", api: "low" },
            { level: "high", api: "xhigh" },
          ],
        },
      },
    });
    await waitFor(() =>
      expect(space.models[0]?.thinking?.levels.map((option) => option.level)).toEqual([
        "low",
        "high",
      ]),
    );
  });

  it("keeps an offered level with no value as null", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [
        { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
      ];
      s.models = [
        {
          ...thinker,
          thinking: sends("low", "high"),
          thinking_levels: ["low", "high"],
        },
      ];
    });
    openProvider(settingsDialog, "manual");
    openModelConfig(settingsDialog, "Atlas");
    flush(() => fireEvent.click(configButton("Thinking level")));
    flush(() => fireEvent.click(configButton("Custom")));
    await waitFor(() =>
      expect(configField<HTMLInputElement>("thinking_offered_low").checked).toBe(true),
    );

    configType("thinking_api_low", "");
    configSave();
    await waitFor(() =>
      expect(space.frames.some((frame) => frame.name === "model_set")).toBe(true),
    );
    const call = space.frames.find((frame) => frame.name === "model_set");
    expect(call?.args).toEqual({
      model: "m1",
      overrides: {
        thinking: {
          mode: "mapping",
          levels: [
            { level: "low", api: null },
            { level: "high", api: "high" },
          ],
        },
      },
    });
    await waitFor(() =>
      expect(space.models[0]?.thinking?.levels).toEqual([
        { level: "low", api: null },
        { level: "high", api: "high" },
      ]),
    );
  });

  it("opens an empty editor for a Model with an explicit null mapping", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [
        { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
      ];
      s.models = [{ ...plain, id: "m1", provider: "v1", thinking: null }];
    });
    openProvider(settingsDialog, "manual");
    openModelConfig(settingsDialog, "Atlas plain");
    flush(() => fireEvent.click(configButton("Thinking level")));
    flush(() => fireEvent.click(configButton("Custom")));
    await waitFor(() =>
      expect(configField<HTMLInputElement>("thinking_offered_high")).toBeTruthy(),
    );
    for (const level of ["off", "minimal", "low", "medium", "high", "max"]) {
      expect(configField<HTMLInputElement>(`thinking_offered_${level}`).checked).toBe(false);
    }
    expect(within(configDialog()).queryByRole("button", { name: /^Reset / })).toBeNull();
    // Save must not send an empty or Off-only mapping.
    configSave();
    expect(space.frames.some((frame) => frame.name === "model_set")).toBe(false);
    flush(() => fireEvent.click(configField<HTMLInputElement>("thinking_offered_off")));
    configSave();
    expect(space.frames.some((frame) => frame.name === "model_set")).toBe(false);

    flush(() => fireEvent.click(configField<HTMLInputElement>("thinking_offered_high")));
    configType("thinking_api_high", "xhigh");
    await waitFor(() => expect(configButton("Save").disabled).toBe(false));
    configSave();
    await waitFor(() =>
      expect(space.frames.some((frame) => frame.name === "model_set")).toBe(true),
    );
    const call = space.frames.find((frame) => frame.name === "model_set");
    expect(call?.args).toEqual({
      model: "m1",
      overrides: {
        thinking: {
          mode: "mapping",
          levels: [
            { level: "off", api: null },
            { level: "high", api: "xhigh" },
          ],
        },
      },
    });
    await waitFor(() =>
      expect(space.models[0]?.thinking?.levels).toEqual([
        { level: "off", api: null },
        { level: "high", api: "xhigh" },
      ]),
    );
  });

  it("offers no thinking editor when an older Space omits the field", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [
        { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
      ];
      const legacy: Record<string, unknown> = {
        ...thinker,
        thinking_levels: ["low", "high"],
      };
      delete legacy.thinking;
      s.models = [legacy as unknown as Model];
    });
    openProvider(settingsDialog, "manual");
    openModelConfig(settingsDialog, "Atlas");
    expect(configDialog().textContent).not.toContain("Thinking level");
    expect(configDialog().querySelector('[name^="thinking_"]')).toBeNull();
    flush(() => fireEvent.click(configButton("Cancel")));
    expect(space.frames.some((frame) => frame.name === "model_set")).toBe(false);
  });

  it("prefills the protocol default when a thinking level is checked and warns only for custom resets on protocol switch", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [
        {
          id: "v1",
          protocol: "anthropic_messages",
          base_url: "http://127.0.0.1:17840/v1",
          vendor: null,
        },
      ];
      s.models = [
        {
          ...plain,
          id: "m1",
          provider: "v1",
          name: "deepseek-v4.1-flash",
          display_name: undefined,
          thinking: {
            levels: [
              { level: "off", api: null },
              { level: "high", api: 8192 },
            ],
          },
          overrides: { context_limit: 800_000 },
        },
        {
          ...plain,
          id: "m2",
          provider: "v1",
          name: "custom-thinker",
          display_name: "Custom Thinker",
          thinking: null,
        },
      ];
    });

    const card = openProvider(settingsDialog, "127.0.0.1:17840");
    await waitFor(() => expect(card.textContent).toContain("deepseek-v4.1-flash"));

    // Checking a new thinking level on an Anthropic Provider prefills its default token budget.
    openModelConfig(settingsDialog, "Custom Thinker");
    flush(() => fireEvent.click(configButton("Thinking level")));
    flush(() => fireEvent.click(configButton("Custom")));
    await waitFor(() =>
      expect(configField<HTMLInputElement>("thinking_offered_high")).toBeTruthy(),
    );
    flush(() => fireEvent.click(configField<HTMLInputElement>("thinking_offered_high")));
    expect(configField<HTMLInputElement>("thinking_api_high").value).toBe("8192");
    configType("thinking_api_high", "12000");
    configSave();
    await waitFor(() => expect(hasConfigDialog()).toBe(false));
    await waitFor(() =>
      expect(space.models.find((m) => m.id === "m2")?.overrides?.thinking).toEqual({
        mode: "mapping",
        levels: [{ level: "high", api: 12000 }],
      }),
    );

    // Switching protocol to OpenAI Responses warns only about the Model with a custom Anthropic budget.
    const menu = card.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
    if (!menu) throw new Error("provider menu not found");
    flush(() => fireEvent.click(menu));
    const editItem = await waitFor(() =>
      within(document.body).getByRole<HTMLButtonElement>("menuitem", { name: /Edit/ }),
    );
    flush(() => fireEvent.click(editItem));
    const select = await waitFor(() => {
      const found = card.querySelector<HTMLSelectElement>('select[name="provider_protocol"]');
      if (!found) throw new Error("provider_protocol select not found");
      return found;
    });
    flush(() => {
      select.value = "openai_responses";
      fireEvent.change(select);
    });
    const form = select.closest("form");
    if (!form) throw new Error("provider edit form not found");
    await waitFor(() => {
      const hint = within(form).getByRole("status");
      expect(hint.textContent).toContain("Custom Thinker");
      expect(hint.textContent).not.toContain("deepseek-v4.1-flash");
    });

    const saveBtn = form.querySelector<HTMLButtonElement>('button[type="submit"]');
    if (!saveBtn) throw new Error("provider edit save button not found");
    flush(() => fireEvent.click(saveBtn));
    await waitFor(() => expect(space.providers[0]?.protocol).toBe("openai_responses"));
    expect(space.models.find((m) => m.id === "m1")?.thinking?.levels).toEqual([
      { level: "off", api: null },
      { level: "high", api: "high" },
    ]);
    expect(space.models.find((m) => m.id === "m2")?.overrides?.thinking).toEqual({
      mode: "mapping",
      levels: [{ level: "high", api: "high" }],
    });
  });
});
