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
import { ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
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

const quiet: Model = {
  id: "m2",
  provider: "v1",
  name: "Atlas mini",
  context_limit: 100_000,
  max_output: 8_000,
  reads_images: false,
  thinks: false,
  tools: false,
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
    models: [
      previewModel(),
      previewModel({
        name: "Atlas old",
        display_name: "Atlas Old",
        status: "deprecated",
        reads_images: false,
        tools: false,
        thinking: null,
        thinks: false,
        thinking_levels: [],
        source: { kind: "catalog", vendor: "openai", model: "Atlas old" },
      }),
    ],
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

function activeScope(settingsDialog: HTMLElement): HTMLElement {
  const dialogs = Array.from(document.querySelectorAll<HTMLElement>('[role="dialog"]'));
  return dialogs.find((dialog) => dialog !== settingsDialog) ?? settingsDialog;
}

function field<T extends HTMLElement>(settingsDialog: HTMLElement, name: string): T {
  const found = activeScope(settingsDialog).querySelector<T>(`[name="${name}"]`);
  if (!found) throw new Error(`no [name="${name}"] in active Settings scope`);
  return found;
}

function typeField(settingsDialog: HTMLElement, name: string, value: string) {
  flush();
  fireEvent.input(field<HTMLInputElement>(settingsDialog, name), { target: { value } });
  flush();
}

function chooseField(settingsDialog: HTMLElement, name: string, value: string) {
  flush();
  fireEvent.change(field<HTMLSelectElement>(settingsDialog, name), { target: { value } });
  flush();
}

function findButton(root: ParentNode, label: string): HTMLButtonElement | null {
  return (
    Array.from(root.querySelectorAll<HTMLButtonElement>("button")).find(
      (known) =>
        known.textContent?.trim() === label || known.getAttribute("aria-label")?.trim() === label,
    ) ?? null
  );
}

function button(settingsDialog: HTMLElement, label: string): HTMLButtonElement {
  const found = findButton(activeScope(settingsDialog), label) ?? findButton(settingsDialog, label);
  if (!found) throw new Error(`no ${label} button`);
  return found;
}

function press(settingsDialog: HTMLElement, label: string) {
  flush(() => fireEvent.click(button(settingsDialog, label)));
}

function maybeVendorButton(
  settingsDialog: HTMLElement,
  idOrName: string,
): HTMLButtonElement | null {
  const scope = activeScope(settingsDialog);
  const byName = scope.querySelector<HTMLButtonElement>(`button[name="vendor:${idOrName}"]`);
  if (byName) return byName;
  return (
    Array.from(scope.querySelectorAll<HTMLButtonElement>('button[name^="vendor:"]')).find((btn) =>
      btn.textContent?.trim().startsWith(idOrName),
    ) ?? null
  );
}

function vendorButton(settingsDialog: HTMLElement, idOrName: string): HTMLButtonElement {
  const found = maybeVendorButton(settingsDialog, idOrName);
  if (!found) throw new Error(`no vendor button for ${idOrName}`);
  return found;
}

function providerCards(settingsDialog: HTMLElement): HTMLElement[] {
  return Array.from(settingsDialog.querySelectorAll<HTMLElement>("[data-provider]"));
}

function providerCard(settingsDialog: HTMLElement, name: string): HTMLElement {
  const card = providerCards(settingsDialog).find((known) => known.textContent?.includes(name));
  if (!card) throw new Error(`no ${name} Provider card`);
  return card;
}

function openProvider(settingsDialog: HTMLElement, name: string): HTMLElement {
  const card = providerCard(settingsDialog, name);
  const toggle = card.querySelector<HTMLButtonElement>("[data-provider-toggle]");
  if (!toggle) throw new Error(`no toggle on ${name} Provider card`);
  if (toggle.getAttribute("aria-expanded") !== "true") {
    flush(() => fireEvent.click(toggle));
  }
  return card;
}

function providerAction(settingsDialog: HTMLElement, name: string, label: string) {
  const card = providerCard(settingsDialog, name);
  const trigger = card.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
  if (!trigger) throw new Error(`no Provider menu on ${name}`);
  flush(() => fireEvent.click(trigger));
  const item = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(
    (known) => known.textContent?.trim() === label,
  );
  if (!item) throw new Error(`no ${label} item in Provider menu`);
  flush(() => fireEvent.click(item));
}

function catalogToggle(settingsDialog: HTMLElement): HTMLElement {
  const toggle = settingsDialog.querySelector<HTMLElement>(
    'summary[aria-controls="model-catalog"]',
  );
  if (!toggle) throw new Error("no catalog summary toggle");
  return toggle;
}

function detailValue(container: HTMLElement, label: string): string {
  const labelNode = within(container).getByText(label);
  const valueNode = labelNode.parentElement?.nextElementSibling;
  if (!valueNode) throw new Error(`no value for ${label}`);
  return valueNode.textContent ?? "";
}

function defaultCard(settingsDialog: HTMLElement): HTMLElement {
  const found = settingsDialog.querySelector<HTMLElement>('[aria-label="Default Model"]');
  if (!found) throw new Error("no Default Model card");
  return found;
}

function defaultTrigger(settingsDialog: HTMLElement): HTMLButtonElement {
  const btn = defaultCard(settingsDialog).querySelector<HTMLButtonElement>(
    'button[aria-haspopup="menu"]',
  );
  if (!btn) throw new Error("no default Model trigger");
  return btn;
}

beforeAll(() => setLocale("en-US"));
beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  forgetShortcutLayers();
});

describe("ModelSection Providers and Catalog slice", () => {
  it("connects a Provider from the catalog", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [];
      s.vendors = [openaiVendor];
    });

    // Empty scope embeds the directory directly without an Add Provider button.
    expect(findButton(settingsDialog, "Add Provider")).toBeNull();
    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    expect(vendorButton(settingsDialog, "OpenAI").textContent).not.toContain("12 Models");

    expect(findButton(settingsDialog, "Connect Provider")).toBeNull();
    expect(space.connects).toHaveLength(0);
    flush(() => fireEvent.click(vendorButton(settingsDialog, "OpenAI")));
    expect(button(settingsDialog, "Connect Provider").disabled).toBe(true);
    typeField(settingsDialog, "api_key", "sk-test");
    expect(button(settingsDialog, "Connect Provider").disabled).toBe(false);

    expect(settingsDialog.querySelector('[name="connect_base_url"]')).toBeNull();
    press(settingsDialog, "Advanced");
    await waitFor(() => expect(field(settingsDialog, "connect_base_url")).toBeTruthy());

    press(settingsDialog, "Connect Provider");
    await waitFor(() => expect(space.connects).toHaveLength(1));
    expect(space.connects[0]).toMatchObject({ vendor: "openai", api_key: "sk-test" });
    await waitFor(() => expect(providerCard(settingsDialog, "OpenAI")).toBeTruthy());
    await waitFor(() => expect(settingsDialog.querySelector('[name="api_key"]')).toBeNull());
    const connectedDefault = space.models.find((model) => model.is_default)?.name;
    await waitFor(() =>
      expect(settingsDialog.textContent).toContain(
        `Provider added. Default Model: OpenAI · ${connectedDefault}`,
      ),
    );
  });

  it("names a Provider value Settings refused", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [];
      s.vendors = [openaiVendor];
      s.refuse.provider_connect = new ProtocolError("invalid_argument", "the API key was rejected");
    });

    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorButton(settingsDialog, "OpenAI")));
    typeField(settingsDialog, "api_key", "sk-bad");
    press(settingsDialog, "Connect Provider");

    await waitFor(() =>
      expect(within(settingsDialog).getByRole("alert").textContent).toContain(
        "the API key was rejected",
      ),
    );
    expect(space.asked).toContain("provider_connect");
    expect(field(settingsDialog, "api_key")).toBeTruthy();
  });

  it("previews live vendor Models with catalog enrichment without writing a Provider", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.vendors = [openaiVendor];
      s.catalogPreviews.openai = openaiPreview();
      s.discoveredModels = openaiPreview().models;
    });
    const seq = space.seq;

    press(settingsDialog, "Add Provider");
    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorButton(settingsDialog, "OpenAI")));
    typeField(settingsDialog, "api_key", "sk-live");
    press(settingsDialog, "Fetch available models");

    const scope = () => activeScope(settingsDialog);
    await waitFor(() => expect(scope().textContent).toContain("Found 2 Models · Default: Atlas"));
    // Discovered models start folded and enable every model without curation checkboxes.
    expect(scope().textContent).not.toContain("Atlas Pro");
    press(settingsDialog, "Show all 2 models");
    await waitFor(() => expect(scope().textContent).toContain("Atlas Pro"));
    expect(scope().querySelector('input[name^="discover_"]')).toBeNull();
    expect(scope().textContent).toContain("Every discovered Model is enabled.");
    expect(scope().textContent).toContain("Context 400,000 · Max output 128,000");
    expect(scope().textContent).toContain("images · tools · Thinking levels: Low · High");
    expect(scope().textContent).toContain("no images · no tools · No thinking");
    expect(scope().textContent).toContain("deprecated");
    expect(space.providerPreviews).toEqual([
      { vendor: "openai", base_url: "", api_key: "sk-live", discover: true },
    ]);
    expect(space.connects).toEqual([]);
    expect(space.providerAdds).toEqual([]);
    expect(space.seq).toBe(seq);
  });

  it("fetches custom endpoint Models with explicit metadata and enables all of them", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.vendors = [openaiVendor];
      s.catalogPreviews.openai = openaiPreview();
      s.discoveredModels = [
        {
          name: "endpoint-atlas",
          display_name: "Endpoint Atlas",
          context_limit: 64_000,
          max_output: 4_000,
          reads_images: false,
          thinks: false,
          tools: true,
          thinking: null,
          thinking_levels: [],
          source: { kind: "discovered" },
        },
        {
          name: "endpoint-mini",
          display_name: "Endpoint Mini",
          context_limit: 32_000,
          max_output: 2_000,
          reads_images: false,
          thinks: false,
          tools: true,
          thinking: null,
          thinking_levels: [],
          source: { kind: "discovered" },
        },
      ];
    });

    press(settingsDialog, "Add Provider");
    await waitFor(() => expect(button(settingsDialog, "Custom endpoint")).toBeTruthy());
    press(settingsDialog, "Custom endpoint");
    typeField(settingsDialog, "base_url", "https://proxy.example/v1");
    typeField(settingsDialog, "api_key", "sk-preview");
    press(settingsDialog, "Advanced");
    flush(() =>
      fireEvent.click(
        within(activeScope(settingsDialog)).getByRole("button", {
          name: "Metadata vendor (optional)",
        }),
      ),
    );
    const vendorOption = await waitFor(() =>
      within(document.body).getByRole("option", { name: "OpenAI" }),
    );
    flush(() => fireEvent.click(vendorOption));
    expect(activeScope(settingsDialog).textContent).toContain(
      "Model IDs match the catalog automatically; pick a vendor here to prefer its specs.",
    );

    press(settingsDialog, "Fetch available models");
    await waitFor(() => expect(space.providerPreviews).toHaveLength(1));
    expect(space.providerPreviews[0]).toEqual({
      base_url: "https://proxy.example/v1",
      api_key: "sk-preview",
      protocol: "chat_completions",
      metadata_vendor: "openai",
      discover: true,
    });
    await waitFor(() => expect(button(settingsDialog, "Show all 2 models")).toBeTruthy());
    expect(activeScope(settingsDialog).textContent).not.toContain("Endpoint Atlas");
    press(settingsDialog, "Show all 2 models");
    await waitFor(() =>
      expect(activeScope(settingsDialog).textContent).toContain("Endpoint Atlas"),
    );
    expect(activeScope(settingsDialog).textContent).toContain("Context 64,000 · Max output 4,000");
    expect(activeScope(settingsDialog).textContent).toContain("Endpoint Mini");
    expect(activeScope(settingsDialog).querySelector('input[name^="discover_"]')).toBeNull();
    expect(space.providerAdds).toEqual([]);

    press(settingsDialog, "Connect Provider");
    await waitFor(() => expect(space.providerAdds).toHaveLength(1));
    expect(space.providerAdds[0]).toEqual({
      protocol: "chat_completions",
      base_url: "https://proxy.example/v1",
      api_key: "sk-preview",
      metadata_vendor: "openai",
      discover: true,
      default_model: "endpoint-atlas",
    });
    await waitFor(() =>
      expect(space.models.some((entry) => entry.name === "endpoint-atlas")).toBe(true),
    );
    expect(space.models.find((entry) => entry.name === "endpoint-atlas")).toMatchObject({
      context_limit: 64_000,
      max_output: 4_000,
      display_name: "Endpoint Atlas",
      source: { kind: "discovered" },
    });
    expect(space.models.find((entry) => entry.name === "endpoint-mini")?.overrides?.enabled).toBe(
      undefined,
    );
  });

  it("adds a custom Provider from Settings and makes its Model the default", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.vendors = [openaiVendor];
    });

    press(settingsDialog, "Add Provider");
    await waitFor(() => expect(button(settingsDialog, "Custom endpoint")).toBeTruthy());
    press(settingsDialog, "Custom endpoint");
    await waitFor(() => expect(field(settingsDialog, "base_url")).toBeTruthy());

    typeField(settingsDialog, "base_url", "https://models.example/v1");
    chooseField(settingsDialog, "protocol", "openai_responses");
    typeField(settingsDialog, "api_key", "sk-settings");
    press(settingsDialog, "Enter Model IDs manually");
    await waitFor(() => expect(field(settingsDialog, "model")).toBeTruthy());
    typeField(settingsDialog, "model", "manual-model");
    press(settingsDialog, "Advanced");
    typeField(settingsDialog, "context_limit", "200000");
    typeField(settingsDialog, "max_output", "16000");

    press(settingsDialog, "Connect Provider");
    await waitFor(() => expect(space.providerAdds).toHaveLength(1));
    expect(space.providerAdds[0]).toEqual({
      protocol: "openai_responses",
      base_url: "https://models.example/v1",
      api_key: "sk-settings",
      declarations: [
        {
          name: "manual-model",
          overrides: { context_limit: 200_000, max_output: 16_000 },
        },
      ],
      default_model: "manual-model",
    });
    const addedAt = space.asked.indexOf("provider_add");
    expect(space.asked.slice(addedAt + 1)).toEqual(
      expect.arrayContaining(["provider_list", "model_list"]),
    );

    await waitFor(() => expect(providerCard(settingsDialog, "models.example")).toBeTruthy());
    await waitFor(() => expect(defaultCard(settingsDialog).textContent).toContain("manual-model"));
    expect(space.models.find((model) => model.name === "Atlas")?.is_default).toBe(false);
    expect(space.models.find((model) => model.name === "manual-model")?.is_default).toBe(true);
    await waitFor(() =>
      expect(settingsDialog.textContent).toContain(
        "Provider added. Default Model: models.example · manual-model",
      ),
    );
    const card = openProvider(settingsDialog, "models.example");
    await waitFor(() => expect(card.textContent).toContain("manual-model"));
    await waitFor(() => expect(document.querySelector('[name="api_key"]')).toBeNull());
    expect(settingsDialog.textContent).not.toContain("sk-settings");
  });

  it("closes the custom Provider form on Cancel in Settings", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.vendors = [openaiVendor];
    });

    press(settingsDialog, "Add Provider");
    await waitFor(() => expect(button(settingsDialog, "Custom endpoint")).toBeTruthy());
    press(settingsDialog, "Custom endpoint");
    await waitFor(() => expect(field(settingsDialog, "base_url")).toBeTruthy());
    typeField(settingsDialog, "base_url", "https://cancelled.example/v1");
    typeField(settingsDialog, "api_key", "sk-cancelled");

    press(settingsDialog, "Cancel");
    await waitFor(() => expect(activeScope(settingsDialog)).toBe(settingsDialog));
    expect(button(settingsDialog, "Add Provider")).toBeTruthy();
    expect(space.providerAdds).toHaveLength(0);
    expect(space.connects).toHaveLength(0);
    expect(document.body.textContent).not.toContain("sk-cancelled");

    press(settingsDialog, "Add Provider");
    await waitFor(() => expect(button(settingsDialog, "Custom endpoint")).toBeTruthy());
    press(settingsDialog, "Custom endpoint");
    await waitFor(() => expect(field(settingsDialog, "base_url")).toBeTruthy());
    expect(field<HTMLInputElement>(settingsDialog, "api_key").value).toBe("");
  });

  it("uses the refreshed catalog in an open Add Provider form", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [];
      s.vendors = [{ ...openaiVendor, id: "old-vendor", name: "Old Vendor" }];
    });
    await waitFor(() => expect(space.asked).toContain("catalog_list"));
    await waitFor(() => expect(vendorButton(settingsDialog, "Old Vendor")).toBeTruthy());

    space.vendors = [openaiVendor];
    press(settingsDialog, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(1));
    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    expect(maybeVendorButton(settingsDialog, "Old Vendor")).toBeNull();
    const refreshedAt = space.asked.indexOf("catalog_refresh");
    expect(space.asked.slice(refreshedAt + 1)).toContain("catalog_list");
    await waitFor(() => expect(settingsDialog.textContent).toContain("Catalog updated"));
  });

  it("recovers the catalog directory when an unchanged refresh follows a failed list", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [];
      s.vendors = [{ ...openaiVendor, id: "old-vendor", name: "Old Vendor" }];
    });
    await waitFor(() => expect(space.asked).toContain("catalog_list"));
    await waitFor(() => expect(vendorButton(settingsDialog, "Old Vendor")).toBeTruthy());

    flush(() => fireEvent.click(catalogToggle(settingsDialog)));
    await waitFor(() => expect(settingsDialog.querySelector("#model-catalog")).toBeTruthy());
    space.refuse.catalog_list = new TypeError("The catalog list is unavailable.");
    press(settingsDialog, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(1));
    await waitFor(() =>
      expect(settingsDialog.querySelector("#model-catalog")?.textContent).toContain(
        t("settings.read.error"),
      ),
    );
    expect(vendorButton(settingsDialog, "Old Vendor")).toBeTruthy();
    const failedRefreshAt = space.asked.indexOf("catalog_refresh");
    expect(space.asked.slice(failedRefreshAt + 1)).toContain("catalog_list");

    await waitFor(() => expect(button(settingsDialog, "Refresh catalog").disabled).toBe(false));
    space.refuse.catalog_list = undefined;
    space.catalogRefreshChanged = false;
    space.vendors = [openaiVendor];
    press(settingsDialog, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(2));
    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    const unchangedRefreshAt = space.asked.lastIndexOf("catalog_refresh");
    expect(space.asked.slice(unchangedRefreshAt + 1)).toContain("catalog_list");
    await waitFor(() =>
      expect(settingsDialog.querySelector("#model-catalog")?.textContent).not.toContain(
        t("settings.read.error"),
      ),
    );
    await waitFor(() => expect(settingsDialog.textContent).toContain("Catalog updated"));
  });

  it("drops a catalog key when a refresh removes its vendor or the catalog", async () => {
    const anthropic = { ...openaiVendor, id: "anthropic", name: "Anthropic" };
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [];
      s.vendors = [openaiVendor, anthropic];
    });

    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorButton(settingsDialog, "OpenAI")));
    const connectForm = settingsDialog.querySelector<HTMLFormElement>("form");
    if (!connectForm) throw new Error("no connect form");
    fireEvent.submit(connectForm);
    await waitFor(() => expect(within(connectForm).getByRole("alert")).toBeTruthy());
    typeField(settingsDialog, "api_key", "sk-openai");

    // Removing the picked vendor clears its selection, error, and typed key.
    space.vendors = [anthropic];
    press(settingsDialog, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(1));
    await waitFor(() => expect(vendorButton(settingsDialog, "Anthropic")).toBeTruthy());
    expect(settingsDialog.querySelector('[name="api_key"]')).toBeNull();
    expect(within(settingsDialog).queryByRole("alert")).toBeNull();

    // Restoring the removed vendor does not resurrect its forgotten selection.
    await waitFor(() => expect(button(settingsDialog, "Refresh catalog").disabled).toBe(false));
    space.vendors = [openaiVendor, anthropic];
    press(settingsDialog, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(2));
    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    expect(settingsDialog.querySelector('[name="api_key"]')).toBeNull();

    // Emptying the catalog falls back to the custom form without carrying over the key.
    flush(() => fireEvent.click(vendorButton(settingsDialog, "OpenAI")));
    typeField(settingsDialog, "api_key", "sk-openai-again");
    space.vendors = [];
    press(settingsDialog, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(3));
    await waitFor(() => expect(maybeVendorButton(settingsDialog, "OpenAI")).toBeNull());
    await waitFor(() => expect(field(settingsDialog, "base_url")).toBeTruthy());
    expect(field<HTMLInputElement>(settingsDialog, "api_key").value).toBe("");
    expect(space.providerAdds).toHaveLength(0);
    expect(space.connects).toHaveLength(0);
  });

  it("falls back to a submittable custom form when an explicit catalog becomes empty", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [];
      s.vendors = [openaiVendor];
    });

    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    press(settingsDialog, "Custom endpoint");
    await waitFor(() => expect(field(settingsDialog, "base_url")).toBeTruthy());
    expect(maybeVendorButton(settingsDialog, "OpenAI")).toBeNull();
    press(settingsDialog, "Back");
    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    expect(settingsDialog.querySelector('input[name="base_url"]')).toBeNull();

    flush(() => fireEvent.click(vendorButton(settingsDialog, "OpenAI")));
    typeField(settingsDialog, "api_key", "sk-old-catalog");

    space.vendors = [];
    press(settingsDialog, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(1));
    await waitFor(() => expect(field(settingsDialog, "base_url")).toBeTruthy());
    expect(field<HTMLInputElement>(settingsDialog, "api_key").value).toBe("");

    typeField(settingsDialog, "base_url", "https://fallback.example/v1");
    typeField(settingsDialog, "api_key", "sk-custom-fallback");
    press(settingsDialog, "Enter Model IDs manually");
    await waitFor(() => expect(field(settingsDialog, "model")).toBeTruthy());
    typeField(settingsDialog, "model", "fallback-model");

    // Once custom is explicitly drafted, a later catalog refresh preserves the draft.
    space.vendors = [openaiVendor];
    press(settingsDialog, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(2));
    await waitFor(() => expect(field(settingsDialog, "base_url")).toBeTruthy());
    expect(field<HTMLInputElement>(settingsDialog, "base_url").value).toBe(
      "https://fallback.example/v1",
    );
    expect(field<HTMLInputElement>(settingsDialog, "api_key").value).toBe("sk-custom-fallback");
    expect(field<HTMLInputElement>(settingsDialog, "model").value).toBe("fallback-model");
    expect(maybeVendorButton(settingsDialog, "OpenAI")).toBeNull();

    await waitFor(() => expect(button(settingsDialog, "Connect Provider").disabled).toBe(false));
    press(settingsDialog, "Connect Provider");
    await waitFor(() => expect(space.providerAdds).toHaveLength(1));
    expect(space.providerAdds[0]).toMatchObject({
      protocol: "chat_completions",
      base_url: "https://fallback.example/v1",
      api_key: "sk-custom-fallback",
      declarations: [{ name: "fallback-model" }],
    });
    expect(space.connects).toHaveLength(0);
  });

  it("keeps custom endpoints available when the catalog cannot be read", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.vendors = [];
      s.refuse.catalog_list = new TypeError("The catalog is unavailable.");
    });

    flush(() => fireEvent.click(catalogToggle(settingsDialog)));
    await waitFor(() =>
      expect(settingsDialog.querySelector("#model-catalog")?.textContent).toContain(
        t("settings.read.error"),
      ),
    );

    press(settingsDialog, "Add Provider");
    await waitFor(() => expect(field(settingsDialog, "base_url")).toBeTruthy());
    expect(activeScope(settingsDialog).querySelector('[name^="vendor:"]')).toBeNull();
    typeField(settingsDialog, "base_url", "http://127.0.0.1:8000/v1");
    chooseField(settingsDialog, "protocol", "anthropic_messages");
    typeField(settingsDialog, "api_key", "sk-offline");
    press(settingsDialog, "Enter Model IDs manually");
    await waitFor(() => expect(field(settingsDialog, "model")).toBeTruthy());
    typeField(settingsDialog, "model", "offline-model");
    press(settingsDialog, "Connect Provider");

    await waitFor(() => expect(space.providerAdds).toHaveLength(1));
    expect(space.providerAdds[0]).toEqual({
      protocol: "anthropic_messages",
      base_url: "http://127.0.0.1:8000/v1",
      api_key: "sk-offline",
      declarations: [{ name: "offline-model" }],
      default_model: "offline-model",
    });
    await waitFor(() => expect(defaultCard(settingsDialog).textContent).toContain("offline-model"));
    await waitFor(() => expect(providerCard(settingsDialog, "127.0.0.1")).toBeTruthy());
    await waitFor(() => expect(activeScope(settingsDialog)).toBe(settingsDialog));
    const card = openProvider(settingsDialog, "127.0.0.1");
    await waitFor(() => expect(card.textContent).toContain("offline-model"));
    await waitFor(() => {
      const alerts = within(settingsDialog).queryAllByRole("alert");
      expect(alerts.every((alert) => alert.closest("#model-catalog") !== null)).toBe(true);
    });
  });

  it("makes one Model the default every Bot starts from", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.models = [
        thinker,
        {
          ...quiet,
          tools: true,
          is_default: false,
          thinking: sends("low"),
          thinking_levels: ["low"],
        },
      ];
    });

    expect(defaultCard(settingsDialog).textContent).toContain("Space default");
    expect(defaultTrigger(settingsDialog).textContent).toContain("Atlas");
    flush(() => fireEvent.click(defaultTrigger(settingsDialog)));
    const menu = await waitFor(() => within(document.body).getByRole("menu"));
    await waitFor(() => expect(menu.contains(document.activeElement)).toBe(true));
    const options = within(menu).getAllByRole<HTMLButtonElement>("menuitemradio");
    expect(options).toHaveLength(2);
    expect(options[0]?.getAttribute("aria-checked")).toBe("true");
    expect(options[1]?.getAttribute("aria-checked")).toBe("false");

    const secondOption = options[1];
    if (!secondOption) throw new Error("missing second default model option");
    flush(() => fireEvent.click(secondOption));
    await waitFor(() => expect(space.defaults).toEqual(["m2"]));
    await waitFor(() => expect(settingsDialog.textContent).toContain("Default Model saved"));
    await waitFor(() => expect(defaultTrigger(settingsDialog).textContent).toContain("Atlas mini"));
    expect(within(document.body).queryByRole("menu")).toBeNull();
  });

  it("shows what the catalog's cache holds and refreshes it", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.catalog = {
        source: "https://models.dev/api.json",
        builtin: false,
        etag: null,
        fetched_at: 1_764_000_000,
        checked_at: 1_764_000_000,
        age_seconds: 60,
        stale: true,
        provider_count: 42,
        cache_path: "/home/catalog.json",
        model_count: 900,
      };
    });

    expect(settingsDialog.querySelector('[data-section="catalog"]')).toBeNull();
    const toggle = catalogToggle(settingsDialog);
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(settingsDialog.querySelector("#model-catalog")).toBeNull();
    flush(() => fireEvent.click(toggle));
    const body = await waitFor(() => {
      const found = settingsDialog.querySelector<HTMLElement>("#model-catalog");
      if (!found) throw new Error("catalog body not open");
      return found;
    });
    expect(toggle.getAttribute("aria-expanded")).toBe("true");

    expect(detailValue(body, "Source")).toContain("https://models.dev/api.json");
    expect(detailValue(body, "Fetched")).toContain("Nov");
    expect(detailValue(body, "Providers")).toBe("42");
    expect(detailValue(body, "Models")).toBe("900");
    expect(detailValue(body, "Freshness")).toContain("A newer catalog is due.");

    press(settingsDialog, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(1));
    await waitFor(() => expect(settingsDialog.textContent).toContain("Catalog updated"));
    await waitFor(() => expect(detailValue(body, "Freshness")).toContain("Up to date"));
  });

  it("refreshes the Models a Provider offers", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.models = [thinker];
    });
    expect(providerCard(settingsDialog, "provider")).toBeTruthy();

    providerAction(settingsDialog, "provider", "Refresh Models");
    await waitFor(() => expect(space.refreshes).toEqual(["v1"]));
    await waitFor(() => expect(settingsDialog.textContent).toContain("Models refreshed"));
  });

  it("protects the default Provider and removes another only with confirmation", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.models = [thinker];
      s.providers.push({
        id: "v2",
        protocol: "chat_completions",
        vendor: null,
        base_url: "https://other.example/v1",
      });
    });

    providerAction(settingsDialog, "provider", "Remove");
    expect(findButton(settingsDialog, "Remove Provider")).toBeNull();
    expect(space.removals).toEqual([]);
    flush(() => closeShortcutLayer());

    providerAction(settingsDialog, "other.example", "Remove");
    await waitFor(() => expect(button(settingsDialog, "Remove Provider")).toBeTruthy());
    expect(space.removals).toEqual([]);
    press(settingsDialog, "Remove Provider");
    await waitFor(() => expect(space.removals).toEqual(["v2"]));
    expect(defaultCard(settingsDialog).textContent).toContain("Atlas");
  });

  it("keeps the last good catalog when the Space has none of its own", async () => {
    const { settingsDialog } = await mountModelsSettings((s) => {
      s.catalog = {
        source: "builtin",
        builtin: true,
        etag: null,
        fetched_at: null,
        checked_at: null,
        age_seconds: null,
        stale: false,
        provider_count: 3,
        cache_path: "/home/catalog.json",
        model_count: 40,
      };
    });

    flush(() => fireEvent.click(catalogToggle(settingsDialog)));
    const body = await waitFor(() => {
      const found = settingsDialog.querySelector<HTMLElement>("#model-catalog");
      if (!found) throw new Error("catalog body not open");
      return found;
    });
    expect(detailValue(body, "Source")).toContain("Built-in snapshot");
    expect(detailValue(body, "Fetched")).toContain("never");
    expect(settingsDialog.textContent).toContain("The last known good catalog is kept.");
  });

  it("says when one Provider offers no Models", async () => {
    const { settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [
        { id: "v1", protocol: "chat_completions", base_url: "http://one", vendor: null },
        { id: "v2", protocol: "chat_completions", base_url: "http://two", vendor: null },
      ];
      s.models = [thinker];
    });

    const cards = providerCards(settingsDialog);
    expect(cards).toHaveLength(2);
    expect(cards[0]?.textContent).toContain("one");
    const emptyCard = openProvider(settingsDialog, "two");
    await waitFor(() =>
      expect(emptyCard.textContent).toContain("This Provider offers no Models yet."),
    );
    const filledCard = openProvider(settingsDialog, "one");
    await waitFor(() => expect(filledCard.textContent).toContain("Atlas"));
  });

  it("keeps a Model that cannot call tools from being the default", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.models = [
        thinker,
        quiet,
        { ...thinker, id: "m3", name: "third", display_name: "Third", is_default: false },
      ];
    });

    expect(defaultCard(settingsDialog).textContent).toContain("Space default");
    flush(() => fireEvent.click(defaultTrigger(settingsDialog)));
    const menu = await waitFor(() => within(document.body).getByRole("menu"));
    const options = within(menu).getAllByRole<HTMLButtonElement>("menuitemradio");
    expect(options).toHaveLength(3);
    expect(options[0]?.getAttribute("aria-checked")).toBe("true");
    const offer = options[1];
    if (!offer) throw new Error("missing non-tool model option");
    expect(offer.disabled).toBe(true);
    expect(offer.textContent).toContain(
      "This Model cannot call tools, so it cannot be the default.",
    );
    flush(() => offer.click());
    await drain();
    expect(space.defaults).toEqual([]);
    expect(options[0]?.getAttribute("aria-checked")).toBe("true");
  });

  it("sends no override when Advanced stays closed", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [];
      s.vendors = [openaiVendor];
    });
    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorButton(settingsDialog, "OpenAI")));
    typeField(settingsDialog, "api_key", "sk-test");

    press(settingsDialog, "Connect Provider");
    await waitFor(() => expect(space.connects).toHaveLength(1));
    expect(space.connects[0]).toEqual({
      vendor: "openai",
      api_key: "sk-test",
      discover: true,
    });
    expect(space.connects[0]).not.toHaveProperty("base_url");
    expect(space.connects[0]).not.toHaveProperty("protocol");
    expect(space.connects[0]).not.toHaveProperty("thinking");
    await waitFor(() => expect(providerCard(settingsDialog, "OpenAI")).toBeTruthy());
  });

  it("keeps catalog overrides after a refused connection so the retry can use them", async () => {
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [];
      s.vendors = [openaiVendor];
      s.refuse.provider_connect = new Error("connection refused");
    });

    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorButton(settingsDialog, "OpenAI")));
    typeField(settingsDialog, "api_key", "sk-test");
    press(settingsDialog, "Advanced");
    typeField(settingsDialog, "connect_base_url", "https://proxy.example/v1");
    chooseField(settingsDialog, "connect_protocol", "anthropic_messages");
    chooseField(settingsDialog, "connect_thinking", "high");
    press(settingsDialog, "Connect Provider");

    await waitFor(() => expect(space.asked).toContain("provider_connect"));
    await waitFor(() => expect(within(settingsDialog).getByRole("alert")).toBeTruthy());
    await waitFor(() =>
      expect(field<HTMLInputElement>(settingsDialog, "api_key").value).toBe("sk-test"),
    );
    expect(field<HTMLInputElement>(settingsDialog, "connect_base_url").value).toBe(
      "https://proxy.example/v1",
    );
    expect(field<HTMLSelectElement>(settingsDialog, "connect_protocol").value).toBe(
      "anthropic_messages",
    );
    expect(field<HTMLSelectElement>(settingsDialog, "connect_thinking").value).toBe("high");
  });

  it("never sends one vendor's base URL with another vendor's key", async () => {
    const anthropic: CatalogVendor = {
      id: "anthropic",
      name: "Anthropic",
      protocol: "anthropic_messages",
      selectable: true,
      api: "https://api.anthropic.com/v1",
      npm: "@ai-sdk/openai",
      env: ["OPENAI_API_KEY"],
      doc: null,
      model_count: 4,
    };
    const { space, settingsDialog } = await mountModelsSettings((s) => {
      s.providers = [];
      s.vendors = [openaiVendor, anthropic];
    });

    await waitFor(() => expect(vendorButton(settingsDialog, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorButton(settingsDialog, "OpenAI")));
    typeField(settingsDialog, "api_key", "sk-openai");
    press(settingsDialog, "Advanced");
    typeField(settingsDialog, "connect_base_url", "https://proxy.example/v1");
    press(settingsDialog, "Connect Provider");
    await waitFor(() => expect(space.connects).toHaveLength(1));
    expect(space.connects[0]).toMatchObject({
      vendor: "openai",
      base_url: "https://proxy.example/v1",
    });
    await waitFor(() => expect(settingsDialog.querySelector('[name="api_key"]')).toBeNull());

    await waitFor(() => expect(button(settingsDialog, "Add Provider").disabled).toBe(false));
    press(settingsDialog, "Add Provider");
    await waitFor(() => expect(vendorButton(settingsDialog, "Anthropic")).toBeTruthy());
    expect(maybeVendorButton(settingsDialog, "openai")).toBeNull();

    typeField(settingsDialog, "vendor_search", "OpenAI");
    const located = await waitFor(() => {
      const row = activeScope(settingsDialog).querySelector<HTMLButtonElement>('[name^="show:"]');
      if (!row) throw new Error("no located Provider row");
      return row;
    });
    expect(located.textContent).toContain("OpenAI");
    const attach =
      activeScope(settingsDialog).querySelector<HTMLButtonElement>('[name="attach:openai"]');
    if (!attach) throw new Error("no attach:openai button");
    flush(() => fireEvent.click(attach));
    expect(field<HTMLInputElement>(settingsDialog, "api_key").value).toBe("");
    press(settingsDialog, "Advanced");
    typeField(settingsDialog, "connect_base_url", "https://proxy.example/v1");

    press(settingsDialog, "Back to Providers");
    await waitFor(() => expect(vendorButton(settingsDialog, "Anthropic")).toBeTruthy());
    flush(() => fireEvent.click(vendorButton(settingsDialog, "Anthropic")));
    if (button(settingsDialog, "Advanced").getAttribute("aria-expanded") !== "true") {
      press(settingsDialog, "Advanced");
    }
    expect(field<HTMLInputElement>(settingsDialog, "connect_base_url").value).toBe("");
    expect(field<HTMLInputElement>(settingsDialog, "api_key").value).toBe("");
    typeField(settingsDialog, "api_key", "sk-anthropic");
    press(settingsDialog, "Connect Provider");
    await waitFor(() => expect(space.connects).toHaveLength(2));
    expect(space.connects[1]).toMatchObject({ vendor: "anthropic", discover: true });
    expect(space.connects[1]).not.toHaveProperty("base_url");
    await waitFor(() => expect(space.providers[1]?.base_url).toBe("https://api.anthropic.com/v1"));
  });

  it("replaces a Provider's key and never shows it again", async () => {
    const { space, settingsDialog } = await mountModelsSettings((next) => {
      next.models = [thinker];
    });
    providerAction(settingsDialog, "provider", "Edit provider");
    await waitFor(() =>
      expect(field<HTMLInputElement>(settingsDialog, "replace_api_key")).toBeTruthy(),
    );
    // A replacement is optional: the form also renames, and the Space keeps
    // the sealed key when the field stays empty.
    expect(button(settingsDialog, "Save").disabled).toBe(false);

    typeField(settingsDialog, "replace_api_key", "sk-new");
    press(settingsDialog, "Save");
    await waitFor(() => expect(space.replaces).toEqual([{ provider: "v1", api_key: "sk-new" }]));
    // The field that held the key closes, and the secret is not part of the
    // page it came from.
    await waitFor(() =>
      expect(settingsDialog.querySelector('[name="replace_api_key"]')).toBeNull(),
    );
    expect(settingsDialog.textContent).not.toContain("sk-new");
  });
});
