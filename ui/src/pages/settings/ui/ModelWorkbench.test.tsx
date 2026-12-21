import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import type { ComponentProps } from "solid-js";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Model, Provider } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { clearModelConfigRequest, requestModelConfig } from "../model/route";
import ModelWorkbench from "./ModelWorkbench";
import { createModelSectionState } from "./settings/sectionState";

type Props = ComponentProps<typeof ModelWorkbench>;

function defaults(overrides: Partial<Props> = {}): Props {
  return {
    state: createModelSectionState(),
    providers: [],
    models: [],
    vendors: [],
    catalog: null,
    catalogLoadStatus: "ready",
    providersStatus: "ready",
    admin: true,
    busy: false,
    onCatalog: async () => true,
    onRefreshCatalog: async () => {},
    onRefreshProviders: async () => {},
    onNote: () => {},
    onConnect: async () => true,
    onProvider: async () => true,
    onRefresh: async () => "endpoint" as const,
    onTest: async () => ({ ok: true, status: "ok", latency_ms: 1 }),
    onAddModels: async () => true,
    onRemoveModel: async () => true,
    onSetModelsEnabled: async () => true,
    onRemove: async () => true,
    onDefault: async () => true,
    onSet: async () => true,
    onReset: async () => true,
    onPreviewCatalog: async () => {
      throw new Error("no preview");
    },
    onPreviewProvider: async () => {
      throw new Error("no preview");
    },
    allowPersonalProviders: true,
    memberCount: 2,
    policiesLoaded: true,
    policiesStatus: "ready",
    onAllowPersonalProviders: async () => true,
    ...overrides,
  };
}

function renderWorkbench(overrides: Partial<Props> = {}) {
  const props = defaults(overrides);
  return render(() => <ModelWorkbench {...props} />);
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

// Space → Models owns the Space's model policies. The personal Provider
// switch leads the Space scope, asks before it takes that ability away, and
// only exists where there is someone to grant it to.
describe("ModelWorkbench personal Provider policy", () => {
  it("offers the policy only to a Space with other Members", () => {
    const solo = renderWorkbench({ memberCount: 1 });
    expect(solo.container.querySelector(".settings-policies")).toBeNull();
    expect(solo.container.querySelector('[name="allow_personal_providers"]')).toBeNull();
    expect(solo.container.textContent).not.toContain("For every Member");
    solo.unmount();

    const shared = renderWorkbench({ memberCount: 3 });
    expect(shared.getByRole("heading", { name: "For every Member" })).toBeTruthy();
    const allow = shared.container.querySelector<HTMLInputElement>(
      '[name="allow_personal_providers"]',
    );
    expect(allow?.checked).toBe(true);
  });

  it("turns the policy on at once but asks before taking it away", async () => {
    const onAllowPersonalProviders = vi.fn(async () => true);
    const denied = renderWorkbench({ allowPersonalProviders: false, onAllowPersonalProviders });
    const allow = denied.container.querySelector<HTMLInputElement>(
      '[name="allow_personal_providers"]',
    ) as HTMLInputElement;
    expect(allow.checked).toBe(false);
    flush(() => fireEvent.click(allow));
    await waitFor(() => expect(onAllowPersonalProviders).toHaveBeenCalledWith(true));
    expect(denied.queryByRole("button", { name: "Disable personal models" })).toBeNull();
    denied.unmount();

    const granted = renderWorkbench({ onAllowPersonalProviders });
    const switchControl = granted.container.querySelector<HTMLInputElement>(
      '[name="allow_personal_providers"]',
    ) as HTMLInputElement;
    flush(() => fireEvent.click(switchControl));
    // The native thumb never reports the unconfirmed change, and the
    // consequence is spelled out before the one confirming press.
    expect(switchControl.checked).toBe(true);
    expect(onAllowPersonalProviders).not.toHaveBeenCalledWith(false);
    expect(
      granted.getByText("Members will no longer be able to run their Bots on personal models."),
    ).toBeTruthy();
    flush(() => fireEvent.click(granted.getByRole("button", { name: "Disable personal models" })));
    await waitFor(() => expect(onAllowPersonalProviders).toHaveBeenCalledWith(false));
    await waitFor(() =>
      expect(granted.queryByRole("button", { name: "Disable personal models" })).toBeNull(),
    );
  });

  it("shows a Member the confirmed policy without a control or an Admin-only scold", () => {
    const view = renderWorkbench({
      admin: false,
      allowPersonalProviders: false,
      onAllowPersonalProviders: async () => true,
    });
    expect(view.container.querySelector('[name="allow_personal_providers"]')).toBeNull();
    expect(view.container.querySelector(".settings-policies .badge")?.textContent).toBe("Off");
    expect(view.getByText("Only the Space Owner and Admins can change these.")).toBeTruthy();
  });

  it("retries a refused policy read from the policy row alone", () => {
    const onRefreshPolicies = vi.fn(async () => {});
    const view = renderWorkbench({
      policiesLoaded: false,
      policiesStatus: "error",
      onRefreshPolicies,
    });
    expect(view.container.querySelector('[name="allow_personal_providers"]')).toBeNull();
    expect(view.getByText("This could not be read.")).toBeTruthy();
    expect(view.container.querySelector(".settings-policies .badge")).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    expect(onRefreshPolicies).toHaveBeenCalledOnce();
  });
});

describe("ModelWorkbench approval model boundary", () => {
  it("leaves the Space review model picker to Approvals, even for an Admin", () => {
    const model = {
      id: "m1",
      provider: "v1",
      name: "Atlas",
      display_name: "Atlas",
      tools: true,
      is_default: true,
      scope: "space",
    } as unknown as Model;
    const provider = {
      id: "v1",
      name: "Vendor",
      kind: "openai",
      base_url: "https://example.test",
      protocol: "chat_completions",
      models: [],
      has_key: true,
      enabled: true,
      scope: "space",
    } as unknown as Provider;
    const view = renderWorkbench({
      admin: true,
      models: [model],
      providers: [provider],
    });
    expect(view.queryByText("Approval model")).toBeNull();
    expect(view.queryByRole("combobox", { name: "Review model" })).toBeNull();
  });

  it("routes scoped and personal-only Model config requests to the Personal scope without swallowing them", async () => {
    const spaceProvider = {
      id: "p-space",
      name: "Space Proxy",
      base_url: "http://127.0.0.1:17840/v1",
      protocol: "openai_responses",
      vendor: null,
      enabled: true,
      scope: "space",
    } as unknown as Provider;
    const personalProvider = {
      id: "p-personal",
      name: "My Proxy",
      base_url: "http://127.0.0.1:17841/v1",
      protocol: "openai_responses",
      vendor: null,
      enabled: true,
      scope: "personal",
    } as unknown as Provider;
    const spaceSharedName = {
      id: "m-space-shared",
      provider: "p-space",
      name: "shared-alias",
      display_name: "Space Shared Alias",
      context_limit: 128_000,
      max_output: 8_192,
      reads_images: false,
      tools: true,
      is_default: true,
      scope: "space",
    } as unknown as Model;
    const personalSharedName = {
      id: "m-personal-shared",
      provider: "p-personal",
      name: "shared-alias",
      display_name: "Personal Shared Alias",
      context_limit: 200_000,
      max_output: 16_384,
      reads_images: false,
      tools: true,
      is_default: false,
      scope: "personal",
    } as unknown as Model;
    const personalOnly = {
      id: "m-personal-only",
      provider: "p-personal",
      name: "private-only-alias",
      display_name: "Private Only Alias",
      context_limit: 256_000,
      max_output: 32_768,
      reads_images: false,
      tools: true,
      is_default: false,
      scope: "personal",
    } as unknown as Model;

    const view = renderWorkbench({
      admin: true,
      allowPersonalProviders: true,
      providers: [spaceProvider, personalProvider],
      models: [spaceSharedName, personalSharedName, personalOnly],
    });

    // Request by model name + explicit personal scope must open the Personal
    // model even when a Space model shares the same name.
    flush(() => requestModelConfig("shared-alias", "personal"));
    await waitFor(() => expect(view.container.querySelector(".model-config")).toBeTruthy());
    expect(view.container.querySelector<HTMLInputElement>("#model-context-limit")?.value).toBe(
      "200000",
    );

    // Return to Space scope, then request a Personal-only model by name with
    // no scope: ModelSection must not swallow the sequence number.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel" })));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Space" })));
    flush(() => requestModelConfig("private-only-alias"));
    await waitFor(() => expect(view.container.querySelector(".model-config")).toBeTruthy());
    expect(view.container.querySelector<HTMLInputElement>("#model-context-limit")?.value).toBe(
      "256000",
    );
    clearModelConfigRequest();
  });
});
