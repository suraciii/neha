import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  AccountCreditSummary,
  Bot,
  CatalogVendor,
  Model,
  Provider,
  ThinkingLevel,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { resetTooltipModality } from "@/shared/ui/Tooltip";
import ChatModelValue from "./ChatModelValue";

const vendors: CatalogVendor[] = [];
const providers: Provider[] = [
  {
    id: "p1",
    protocol: "openai_responses",
    base_url: "https://api.openai.com/v1",
    vendor: "openai",
  },
];

function model(id: string, name: string, options: { isDefault?: boolean } = {}): Model {
  return {
    id,
    name,
    provider: "p1",
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: false,
    tools: true,
    thinking: null,
    thinking_levels: [],
    is_default: options.isDefault ?? false,
  };
}

const models = [
  model("m1", "GPT-5"),
  model("m2", "GPT-4o", { isDefault: true }),
  model("m3", "o3"),
];

function bot(owner: string): Bot {
  return {
    id: "b1",
    owner,
    name: "Scout",
    access: { kind: "owner_only" },
    model: "m1",
    thinking: "medium",
  } as unknown as Bot;
}

function account(id: string): Account {
  return { id, display_name: "Ada", is_admin: true, role: "owner" };
}

beforeEach(() => setLocale("en-US"));
afterEach(() => {
  resetTooltipModality();
  cleanup();
  forgetShortcutLayers();
});

function expectTooltip(trigger: Element | null, expected: string) {
  if (!(trigger instanceof HTMLElement)) throw new Error("missing tooltip trigger");
  expect(trigger.getAttribute("title")).toBeNull();
  fireEvent.keyDown(document, { key: "Tab" });
  trigger.focus();
  flush();
  expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(expected);
  fireEvent.blur(trigger);
  resetTooltipModality();
  flush();
}

describe("the Chat's Model value", () => {
  it("shows the Model and level and saves a choice in place", async () => {
    const onModel = vi.fn(async () => true);
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={bot("u1")}
        models={models}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={onModel}
      />
    ));
    await waitFor(() => expect(view.container.textContent).toContain("GPT-5 · Medium"));

    const trigger = view.getByRole("button", { name: /Model GPT-5 · Medium/ });
    // A Model the reader chose keeps its short name and level in the capsule;
    // only the inherited default collapses to its glyph.
    expect(trigger.classList.contains("bot-model__trigger--compact")).toBe(false);
    flush(() => fireEvent.click(trigger));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    const row = [...picker.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find(
      (entry) => entry.querySelector(".bot-model__name")?.textContent === "GPT-4o",
    );
    if (!row) throw new Error("no GPT-4o row");
    flush(() => fireEvent.click(row.querySelector('input[type="radio"]') as HTMLInputElement));
    await waitFor(() => expect(onModel).toHaveBeenCalledWith("m2", null));
    // The value answers before the record's event lands.
    await waitFor(() => expect(view.container.textContent).toContain("GPT-4o"));
  });

  it("does not apply the Space default level to a fixed Model", () => {
    const fixed = { ...bot("u1"), thinking: null } as Bot;
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={fixed}
        models={models}
        providers={providers}
        vendors={vendors}
        defaultThinking="high"
        busy={false}
        onModel={async () => true}
      />
    ));
    expect(view.container.textContent).toContain("GPT-5");
    expect(view.container.textContent).not.toContain("High");
  });

  it("names the Provider of a same-named Model in the Chat value", async () => {
    const colliding: Model[] = [
      { ...model("m1", "atlas"), display_name: "Atlas" },
      { ...model("m5", "atlas"), provider: "p2", display_name: "Atlas" },
    ];
    const both: Provider[] = [
      ...providers,
      {
        id: "p2",
        protocol: "chat_completions",
        base_url: "https://west.example/v1",
        vendor: null,
      },
    ];
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={{ ...bot("u1"), model: "m5" } as Bot}
        models={colliding}
        providers={both}
        vendors={vendors}
        busy={false}
        onModel={async () => true}
      />
    ));
    await waitFor(() => expect(view.container.textContent).toContain("Atlas · west.example"));
    expect(view.container.textContent).not.toContain("Atlas · api.openai.com");
  });

  it("resolves the Space preference against a fixed thinking Model", () => {
    const thinkingModel: Model = {
      ...model("m4", "Claude Thinking"),
      thinks: true,
      thinking: {
        levels: [
          { level: "off", api: null },
          { level: "low", api: "low" },
          { level: "medium", api: "medium" },
        ],
      },
    };
    const fixed = { ...bot("u1"), model: "m4", thinking: null } as Bot;
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={fixed}
        models={[...models, thinkingModel]}
        providers={providers}
        vendors={vendors}
        defaultThinkingPreference="high"
        busy={false}
        onModel={async () => true}
      />
    ));
    expect(view.container.textContent).toContain("Claude Thinking · Medium");
  });

  it("shows the record's value when another writer wins the race", async () => {
    const [current, setCurrent] = createSignal(bot("u1"));
    const onModel = vi.fn(() => new Promise<boolean>(() => {}));
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={current()}
        models={models}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={onModel}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Model GPT-5/ })));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    const row = [...picker.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find(
      (entry) => entry.querySelector(".bot-model__name")?.textContent === "GPT-4o",
    );
    if (!row) throw new Error("no GPT-4o row");
    flush(() => fireEvent.click(row.querySelector('input[type="radio"]') as HTMLInputElement));
    await waitFor(() => expect(onModel).toHaveBeenCalled());

    // Another client writes o3 before this write answers.
    setCurrent({ ...bot("u1"), model: "m3", thinking: null } as Bot);
    flush();
    expect(view.container.textContent).toContain("o3");
    expect(view.container.textContent).not.toContain("GPT-4o");
  });

  it("keeps the latest of two writes whose reads follow each command", async () => {
    const [current, setCurrent] = createSignal(bot("u1"));
    const onModel = vi.fn(async (model: string | null, thinking: string | null) => {
      // The page reads the Bot back before it answers the composer.
      setCurrent({ ...bot("u1"), model, thinking } as Bot);
      return true;
    });
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={current()}
        models={models}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={onModel}
      />
    ));
    const picker = () => {
      const surface = document.querySelector<HTMLElement>(".bot-model__picker");
      if (!surface) throw new Error("picker did not open");
      return surface;
    };
    const row = (name: string) => {
      const found = [...picker().querySelectorAll<HTMLLabelElement>(".bot-model__row")].find(
        (entry) => entry.querySelector(".bot-model__name")?.textContent === name,
      );
      if (!found) throw new Error(`no ${name} row`);
      return found;
    };
    const choose = async (name: string, count: number) => {
      flush(() =>
        fireEvent.click(row(name).querySelector('input[type="radio"]') as HTMLInputElement),
      );
      await waitFor(() => expect(onModel).toHaveBeenCalledTimes(count));
      flush();
    };

    flush(() => fireEvent.click(view.getByRole("button", { name: /Model GPT-5/ })));
    await choose("GPT-4o", 1);
    await choose("o3", 2);
    expect(view.container.textContent).toContain("o3");
  });

  it("accepts the record when another writer changed it before the read-back", async () => {
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={bot("u1")}
        models={models}
        providers={providers}
        vendors={vendors}
        busy={false}
        // The command was accepted, but the page's read found A again because
        // another client switched it back first.
        onModel={async () => true}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Model GPT-5/ })));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    const row = [...picker.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find(
      (entry) => entry.querySelector(".bot-model__name")?.textContent === "GPT-4o",
    );
    if (!row) throw new Error("no GPT-4o row");
    flush(() => fireEvent.click(row.querySelector('input[type="radio"]') as HTMLInputElement));
    await waitFor(() => expect(view.container.textContent).toContain("GPT-5"));
    expect(view.container.textContent).not.toContain("GPT-4o");
  });

  it("tells a read-only reader why the value cannot run", () => {
    const pausedProviders = providers.map((provider) => ({ ...provider, enabled: false }));
    const paused = render(() => (
      <ChatModelValue
        account={account("u2")}
        bot={bot("u1")}
        models={models}
        providers={pausedProviders}
        vendors={vendors}
        busy={false}
        onModel={async () => false}
      />
    ));
    const pausedValue = paused.container.querySelector(".chat-model__value--readonly");
    expect(pausedValue?.textContent).toContain("GPT-5 · Medium · Paused");
    expectTooltip(
      pausedValue,
      "GPT-5 · Medium — This Model's Provider is paused. Choose another Model to keep working.",
    );
    cleanup();

    const disabled = render(() => (
      <ChatModelValue
        account={account("u2")}
        bot={bot("u1")}
        models={models.map((entry) =>
          entry.id === "m1" ? { ...entry, overrides: { enabled: false } } : entry,
        )}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={async () => false}
      />
    ));
    const disabledValue = disabled.container.querySelector(".chat-model__value--readonly");
    expect(disabledValue?.textContent).toContain("GPT-5 · Medium · disabled");
    expectTooltip(
      disabledValue,
      "GPT-5 · Medium — This Model is disabled. Choose another Model to keep working.",
    );
  });

  it("marks a read-only Bot's Personal Model stopped by Space policy as disabled", () => {
    const personal: Model = { ...model("m-personal", "Personal Model"), scope: "personal" };
    const view = render(() => (
      <ChatModelValue
        account={account("u2")}
        bot={{ ...bot("u1"), model: "m-personal" } as Bot}
        models={[...models, personal]}
        providers={providers}
        vendors={vendors}
        allowPersonalProviders={false}
        busy={false}
        onModel={async () => false}
      />
    ));
    const value = view.container.querySelector(".chat-model__value--readonly");
    expect(value?.textContent).toContain("Personal Model · Medium · disabled");
    expectTooltip(value, "Personal Model · Medium — This Space turned off Personal Models.");
  });

  it("keeps a following Bot's Model and level accessible while the capsule stays compact", () => {
    const following = { ...bot("u1"), model: null, thinking: null } as Bot;
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={following}
        models={models}
        providers={providers}
        vendors={vendors}
        defaultThinking="low"
        busy={false}
        onModel={async () => true}
      />
    ));
    const trigger = view.getByRole("button", { name: /Follow default · GPT-4o · Low/ });
    expect(trigger.classList.contains("bot-model__trigger--compact")).toBe(true);
    expectTooltip(trigger, "Follow default · GPT-4o · Low");
  });

  it("puts the Bot's value back when the Space refuses the choice", async () => {
    const onModel = vi.fn(async () => false);
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={bot("u1")}
        models={models}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={onModel}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Model GPT-5/ })));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    const row = [...picker.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find(
      (entry) => entry.querySelector(".bot-model__name")?.textContent === "GPT-4o",
    );
    if (!row) throw new Error("no GPT-4o row");
    flush(() => fireEvent.click(row.querySelector('input[type="radio"]') as HTMLInputElement));
    await waitFor(() => expect(view.getByRole("alert").textContent).toContain("did not save"));
    expect(view.container.textContent).toContain("GPT-5 · Medium");
  });

  it("hands a refused save to the composer so the capsule keeps its single line", async () => {
    const onError = vi.fn<(message: string | null) => void>();
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={bot("u1")}
        models={models}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={async () => false}
        onError={onError}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Model GPT-5/ })));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    const row = [...picker.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find(
      (entry) => entry.querySelector(".bot-model__name")?.textContent === "GPT-4o",
    );
    if (!row) throw new Error("no GPT-4o row");
    flush(() => fireEvent.click(row.querySelector('input[type="radio"]') as HTMLInputElement));
    await waitFor(() =>
      expect(onError).toHaveBeenLastCalledWith("The Space did not save that Model choice."),
    );
    // The inline alert stays out of the way while the composer owns the message.
    expect(view.queryByRole("alert")).toBeNull();
  });

  it("names the default level in a shared Bot's value too", () => {
    const following = { ...bot("u1"), model: null, thinking: null } as Bot;
    const view = render(() => (
      <ChatModelValue
        account={account("u2")}
        bot={following}
        models={models}
        providers={providers}
        vendors={vendors}
        defaultThinking="low"
        busy={false}
        onModel={async () => false}
      />
    ));
    const value = view.container.querySelector(".chat-model__value--readonly");
    expect(value?.tagName).toBe("BUTTON");
    expect(value?.getAttribute("aria-haspopup")).toBe("dialog");
    expect(value?.classList.contains("chat-model__value--compact")).toBe(true);
    expect(value?.textContent).toBe("Follow default · GPT-4o · Low");
    expectTooltip(
      value,
      "Follow default · GPT-4o · Low — Only the Bot owner can change its Model.",
    );
  });

  it("opens a shared Bot's value in a read-only dialog and never offers a write", async () => {
    const onModel = vi.fn(async () => false);
    const view = render(() => (
      <ChatModelValue
        account={account("u2")}
        bot={bot("u1")}
        models={models}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={onModel}
      />
    ));
    const value = view.getByRole("button", { name: "GPT-5 · Medium" });
    expect(value.classList.contains("chat-model__value--compact")).toBe(false);
    expect(value.getAttribute("aria-haspopup")).toBe("dialog");
    expect(value.getAttribute("aria-expanded")).toBe("false");
    expectTooltip(value, "GPT-5 · Medium — Only the Bot owner can change its Model.");
    expect(value.getAttribute("aria-label")).toBe("GPT-5 · Medium");
    expect(value.querySelector(".chat-model__value-readonly-icon")).toBeTruthy();

    flush(() => fireEvent.click(value));
    const dialog = document.querySelector<HTMLElement>(".chat-model__readonly-panel");
    if (!dialog) throw new Error("read-only dialog did not open");
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-label")).toBe("Model and thinking level");
    expect(dialog.textContent).toContain("GPT-5 · Medium");
    expect(dialog.textContent).toContain("Only the Bot owner can change its Model.");
    expect(
      dialog.querySelector("button, input, label, [role='radio'], [role='switch']"),
    ).toBeNull();
    expect(onModel).not.toHaveBeenCalled();

    // Escape closes the popover and hands the keyboard back to the value.
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(document.querySelector(".chat-model__readonly-panel")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(value));
    expect(onModel).not.toHaveBeenCalled();
  });

  it("shows only Choose model when the current Model is unavailable and another one can run", () => {
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={{ ...bot("u1"), model: "gone", model_name: "Atlas" } as Bot}
        models={models}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={async () => true}
      />
    ));
    const trigger = view.getByRole("button", { name: "Choose model" });
    expect(trigger.classList.contains("bot-model__trigger--choose")).toBe(true);
    expect(trigger.textContent).toBe("Choose model");
    expect(view.container.textContent).not.toContain("Atlas");
    flush(() => fireEvent.click(trigger));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    expect(picker.querySelector(".bot-model__warn")).toBeNull();
    expect(picker.textContent).toContain("GPT-4o");
  });

  it("pins the default and returns to following through the immediate switch", async () => {
    const [current, setCurrent] = createSignal<Bot>({
      ...bot("u1"),
      model: null,
      thinking: null,
    } as Bot);
    const onModel = vi.fn(async (model: string | null, thinking: ThinkingLevel | null) => {
      setCurrent({ ...bot("u1"), model, thinking } as Bot);
      return true;
    });
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={current()}
        models={models}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={onModel}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Model Follow default/ })));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    const follow = picker.querySelector<HTMLInputElement>(".bot-model__setting .switch__input");
    if (!follow) throw new Error("no follow switch");
    flush(() => fireEvent.click(follow));
    await waitFor(() => expect(onModel).toHaveBeenCalledWith("m2", null));
    await waitFor(() => expect(follow.checked).toBe(false));
    flush(() => fireEvent.click(follow));
    await waitFor(() => expect(onModel).toHaveBeenLastCalledWith(null, null));
    await waitFor(() => expect(follow.checked).toBe(true));
  });

  it("puts a refused follow switch back and reports the refused save", async () => {
    const onModel = vi.fn(async () => false);
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={{ ...bot("u1"), model: null, thinking: null } as Bot}
        models={models}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={onModel}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Model Follow default/ })));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    const follow = picker.querySelector<HTMLInputElement>(".bot-model__setting .switch__input");
    if (!follow) throw new Error("no follow switch");
    flush(() => fireEvent.click(follow));
    await waitFor(() => expect(view.getByRole("alert").textContent).toContain("did not save"));
    // The Bot still follows the default; the switch and the one check show it.
    await waitFor(() => expect(follow.checked).toBe(true));
    expect(picker.querySelectorAll(".bot-model__check")).toHaveLength(1);
  });

  it("keeps the nearest supported level, or following, when the Model changes", async () => {
    const thinking = (id: string, name: string, levels: ThinkingLevel[]): Model => ({
      ...model(id, name),
      thinks: true,
      thinking: { levels: levels.map((level) => ({ level, api: level === "off" ? null : level })) },
    });
    const rich = thinking("m-rich", "Rich", ["low", "medium", "high"]);
    const narrow = thinking("m-narrow", "Narrow", ["low", "high"]);
    const onModel = vi.fn(async () => true);
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={{ ...bot("u1"), model: "m-rich", thinking: "medium" } as Bot}
        models={[rich, narrow]}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={onModel}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Model Rich · Medium/ })));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    const row = [
      ...picker.querySelectorAll<HTMLLabelElement>(".bot-model__list--models .bot-model__row"),
    ].find((entry) => entry.querySelector(".bot-model__name")?.textContent === "Narrow");
    if (!row) throw new Error("no Narrow row");
    flush(() => fireEvent.click(row.querySelector('input[type="radio"]') as HTMLInputElement));
    await waitFor(() => expect(onModel).toHaveBeenCalledWith("m-narrow", "low"));
    cleanup();

    // A Bot that follows the Space's level keeps following it across the change.
    const followOnModel = vi.fn(async () => true);
    const second = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={{ ...bot("u1"), model: "m-rich", thinking: null } as Bot}
        models={[rich, narrow]}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={followOnModel}
      />
    ));
    flush(() => fireEvent.click(second.getByRole("button", { name: /Model Rich/ })));
    const picker2 = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker2) throw new Error("picker did not reopen");
    const row2 = [
      ...picker2.querySelectorAll<HTMLLabelElement>(".bot-model__list--models .bot-model__row"),
    ].find((entry) => entry.querySelector(".bot-model__name")?.textContent === "Narrow");
    if (!row2) throw new Error("no Narrow row");
    flush(() => fireEvent.click(row2.querySelector('input[type="radio"]') as HTMLInputElement));
    await waitFor(() => expect(followOnModel).toHaveBeenCalledWith("m-narrow", null));
  });

  it("puts a refused thinking level back on the value and the segmented bar", async () => {
    const thinker: Model = {
      ...model("m-think", "Thinker"),
      thinks: true,
      thinking: {
        levels: (["low", "medium", "high"] as ThinkingLevel[]).map((level) => ({
          level,
          api: level,
        })),
      },
    };
    const onModel = vi.fn(async () => false);
    const view = render(() => (
      <ChatModelValue
        account={account("u1")}
        bot={{ ...bot("u1"), model: "m-think", thinking: "low" } as Bot}
        models={[thinker]}
        providers={providers}
        vendors={vendors}
        busy={false}
        onModel={onModel}
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Model Thinker · Low/ })));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("picker did not open");
    const item = (name: string) =>
      [
        ...picker.querySelectorAll<HTMLButtonElement>(".bot-model__segmented .segmented__item"),
      ].find((button) => button.textContent === name);
    flush(() => fireEvent.click(item("High") as HTMLButtonElement));
    await waitFor(() => expect(onModel).toHaveBeenCalledWith("m-think", "high"));
    await waitFor(() => expect(view.getByRole("alert").textContent).toContain("did not save"));
    expect(view.container.textContent).toContain("Thinker · Low");
    expect(item("Low")?.getAttribute("aria-pressed")).toBe("true");
    expect(item("High")?.getAttribute("aria-pressed")).toBe("false");
  });
});

describe("the Chat's Model value credit classification", () => {
  const depModel: Model = {
    ...model("dm-paid", "GPT-4o"),
    scope: "deployment",
    pricing: { input: 2_500_000, output: 10_000_000 },
  };
  const depProvider: Provider = {
    id: "p1",
    protocol: "openai_responses",
    base_url: "https://api.openai.com/v1",
    vendor: "openai",
    scope: "deployment",
  };
  const credit = (overrides: Partial<AccountCreditSummary> = {}): AccountCreditSummary => ({
    granted_micro_usd: 0,
    spent_micro_usd: 0,
    compute_spent_micro_usd: 0,
    model_spent_micro_usd: 0,
    remaining_micro_usd: 0,
    low_credit: false,
    exhausted: true,
    suspended: false,
    global_paused: false,
    ...overrides,
  });

  it("distinguishes unfunded from exhausted credit in the read-only hint", () => {
    const shared = { ...bot("u1"), model: "dm-paid" } as Bot;
    const unfunded = render(() => (
      <ChatModelValue
        account={account("u2")}
        bot={shared}
        models={[depModel]}
        providers={[depProvider]}
        vendors={vendors}
        deploymentCredit={credit()}
        busy={false}
        onModel={async () => false}
      />
    ));
    expect(unfunded.container.textContent).toContain("Needs credits");
    flush(() => fireEvent.click(unfunded.container.querySelector("button")!));
    expect(document.body.textContent).toContain("No Account Credits have been granted yet");
    cleanup();

    const exhausted = render(() => (
      <ChatModelValue
        account={account("u2")}
        bot={shared}
        models={[depModel]}
        providers={[depProvider]}
        vendors={vendors}
        deploymentCredit={credit({
          granted_micro_usd: 10_000_000,
          spent_micro_usd: 10_000_000,
          remaining_micro_usd: 0,
        })}
        busy={false}
        onModel={async () => false}
      />
    ));
    flush(() => fireEvent.click(exhausted.container.querySelector("button")!));
    expect(document.body.textContent).toContain("used up");
  });
});
