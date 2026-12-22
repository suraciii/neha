import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Bot,
  BotAccess,
  BotTemplateStatusResult,
  Commands,
  Computer,
  MemoryList,
  Model,
  ResponseMode,
  User,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { botVoiceChoice, SPEECH_VOICES, setBotVoiceChoice } from "@/shared/audio";
import { setLocale, t } from "@/shared/i18n";
import type { WriteOutcome } from "@/shared/lib/errors";
import { dateTimeLabel } from "@/shared/lib/format";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { FakeCommands, space } from "@/test/fakeSpace";
import { emptyStandingWork } from "../../model/standing";
import BotPanel from "../BotPanel";

const memories = (): MemoryList => ({ entries: [], used: {}, limits: {} });

interface Options {
  bot?: Bot;
  getBot?: () => Bot;
  getUsers?: () => User[];
  users?: User[];
  initialTab?: "info" | "share";
  soloLocal?: boolean;
  mobile?: boolean;
  memories?: MemoryList;
  models?: Model[];
  allowPersonalProviders?: boolean;
  computer?: Computer | null;
  computers?: Computer[];
  onRename?: (name: string) => Promise<boolean>;
  onInstructions?: (text: string) => Promise<boolean>;
  onRequestDelete?: () => void;
  onAccess?: (access: BotAccess) => WriteOutcome | Promise<WriteOutcome>;
  onOpenComputerSettings?: (computer: string) => void;
  onResponseMode?: (mode: ResponseMode) => Promise<boolean>;
  onShareAsTemplate?: (bot: Bot) => void;
  publicPagesEnabled?: boolean;
  templateLink?: BotTemplateStatusResult | null | (() => BotTemplateStatusResult | null);
  onTemplateLinkChanged?: (bot: string) => Promise<void> | void;
  standingSupported?: boolean;
}

const TEMPLATE_FILE = "a".repeat(64);

function activeTemplateLink(
  overrides: Partial<BotTemplateStatusResult> = {},
): BotTemplateStatusResult {
  return {
    bot: space.bot.id,
    url: "https://pages.example/t/token-1",
    published_at: "2026-01-02T03:04:00.000Z",
    updated_at: "2026-01-02T03:04:00.000Z",
    snapshot: TEMPLATE_FILE,
    ...overrides,
  };
}

function revokedTemplateLink(): BotTemplateStatusResult {
  return {
    bot: space.bot.id,
    published_at: "2026-01-02T03:04:00.000Z",
    updated_at: "2026-01-03T03:04:00.000Z",
    revoked_at: "2026-01-03T03:04:00.000Z",
  };
}

function renderPanel(options: Options = {}) {
  const commands = new FakeCommands() as unknown as Commands;
  const answer = vi.fn(async () => true);
  const accessAnswer = vi.fn(async (): Promise<WriteOutcome> => ({ ok: true }));
  const standing = emptyStandingWork();
  standing.supported = options.standingSupported ?? true;
  const bot = () => (options.getBot ? options.getBot() : (options.bot ?? space.bot));
  const users = () => (options.getUsers ? options.getUsers() : (options.users ?? []));
  const sourceLink = options.templateLink;
  const templateLink = typeof sourceLink === "function" ? sourceLink : () => sourceLink ?? null;
  return render(() => (
    <BotPanel
      initialTab={options.initialTab}
      soloLocal={options.soloLocal}
      mobile={options.mobile}
      account={space.account}
      boards={[]}
      commands={commands}
      bot={bot()}
      computer={options.computer ?? null}
      computers={options.computers ?? []}
      models={options.models ?? []}
      providers={[]}
      allowPersonalProviders={options.allowPersonalProviders}
      rules={[]}
      memories={options.memories ?? memories()}
      users={users()}
      skills={[]}
      mcps={[]}
      status="idle"
      activity={null}
      busy={false}
      error={null}
      onClose={() => {}}
      onRename={options.onRename ?? answer}
      onDescription={answer}
      onInstructions={options.onInstructions ?? answer}
      onPicture={answer}
      onAccess={options.onAccess ?? accessAnswer}
      onResponseMode={options.onResponseMode ?? answer}
      onManagePlugins={() => {}}
      onOpenComputerSettings={options.onOpenComputerSettings}
      onRequestDelete={options.onRequestDelete ?? (() => {})}
      onShareAsTemplate={options.onShareAsTemplate}
      publicPagesEnabled={options.publicPagesEnabled}
      templateLink={templateLink()}
      onTemplateLinkChanged={options.onTemplateLinkChanged}
      onModel={answer}
      onGrantAdd={() => {}}
      onGrantRemove={() => {}}
      onReadGrantAdd={() => {}}
      onReadGrantRemove={() => {}}
      onFullAccess={() => {}}
      onMove={() => {}}
      onReset={() => {}}
      onRuleAdd={() => {}}
      onRulesRemove={() => {}}
      onMemoryRemove={() => {}}
      onMemorySave={answer}
      standing={standing}
      onStandingLoad={() => {}}
      onStandingHistory={() => {}}
      onStandingPause={() => {}}
      onStandingRun={() => {}}
      onStandingRemove={async () => {}}
      onStandingEdit={() => {}}
      notificationBusy={() => false}
      notificationMuted={() => false}
      onNotificationMute={answer}
      groupIds={[]}
    />
  ));
}

function panel(view: { container: HTMLElement }): HTMLElement {
  const element = view.container.querySelector<HTMLElement>(".bot-panel");
  if (!element) throw new Error("no Bot settings panel");
  return element;
}

function field(
  view: { container: HTMLElement },
  name: string,
): HTMLInputElement | HTMLTextAreaElement {
  const element = view.container.querySelector<HTMLInputElement | HTMLTextAreaElement>(
    `[name="${name}"]`,
  );
  if (!element) throw new Error(`no field ${name}`);
  return element;
}

function type(view: { container: HTMLElement }, name: string, value: string): void {
  flush(() => fireEvent.input(field(view, name), { target: { value } }));
}

function leave(view: { container: HTMLElement }, name: string): void {
  flush(() => fireEvent.blur(field(view, name)));
}

type View = { container: HTMLElement };

function member(id: string, display_name: string, role: User["role"] = "member"): User {
  return { id, display_name, role, authenticator: false };
}

function spaceUsers(...rest: User[]): User[] {
  return [member("u1", "Ada", "owner"), ...rest];
}

function accessRadio(view: View, value: BotAccess["kind"]): HTMLInputElement {
  const input = view.container.querySelector<HTMLInputElement>(
    `input[name="bot_access"][value="${value}"]`,
  );
  if (!input) throw new Error(`no access radio ${value}`);
  return input;
}

function saveAccessButton(view: View): HTMLButtonElement {
  const button = view.container.querySelector<HTMLButtonElement>("[data-bot-access-save]");
  if (!button) throw new Error("no Save access button");
  return button;
}

function botAccessError(view: View): HTMLElement {
  const error = view.container.querySelector<HTMLElement>("[data-bot-access-error]");
  if (!error) throw new Error("no inline access error");
  return error;
}

function picker(): HTMLElement {
  const dialog = document.querySelector<HTMLElement>(".bot-picker");
  if (!dialog) throw new Error("no member picker");
  return dialog;
}

function pickerCheckbox(id: string): HTMLInputElement {
  const input = document.querySelector<HTMLInputElement>(`input[name="access_user_${id}"]`);
  if (!input) throw new Error(`no picker checkbox ${id}`);
  return input;
}

function pickerButton(label: string): HTMLButtonElement {
  const button = [...picker().querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => known.textContent?.trim() === label,
  );
  if (!button) throw new Error(`no picker button ${label}`);
  return button;
}

function openPicker(view: View): void {
  const trigger = view.container.querySelector<HTMLButtonElement>("[data-bot-access-pick]");
  if (!trigger) throw new Error("no Specific members picker trigger");
  flush(() => fireEvent.click(trigger));
}

function pickMembers(view: View, ids: string[]): void {
  openPicker(view);
  for (const id of ids) {
    flush(() => fireEvent.click(pickerCheckbox(id)));
  }
  flush(() =>
    fireEvent.click(document.querySelector<HTMLButtonElement>("[data-bot-picker-done]")!),
  );
}

// One panel whose bot and User list the test can change, with writes that only
// move the server-held Bot once they succeed. It models the shell around the
// panel, never the command surface.
function renderLive(
  options: {
    bot?: Bot;
    users?: User[];
    models?: Model[];
    // Whether the accepted write also refreshes the Bot the panel holds, as
    // the page read that follows a save does. A test leaves it false to see
    // the write land before that read answers.
    syncAccess?: boolean;
    // How many saves wait for the test to release them, so a read from
    // elsewhere can land while the write is still on its way.
    holdAccess?: number;
  } = {},
) {
  const [bot, setBot] = createSignal<Bot>(options.bot ?? { ...space.bot });
  const [users, setUsers] = createSignal<User[]>(
    options.users ?? spaceUsers(member("u2", "Grace"), member("u3", "Linus")),
  );
  const accesses: BotAccess[] = [];
  const responses: ResponseMode[] = [];
  let refuseAccess = false;
  let accessFailure: unknown = new ProtocolError("forbidden", "only the owner changes sharing");
  let refuseResponse = false;
  const accessGates: (() => void)[] = [];
  let heldAccess = options.holdAccess ?? 0;
  const onAccess = vi.fn(async (access: BotAccess): Promise<WriteOutcome> => {
    accesses.push(access);
    if (refuseAccess) return { ok: false, error: accessFailure };
    if (heldAccess > 0) {
      heldAccess -= 1;
      await new Promise<void>((resolve) => accessGates.push(resolve));
    }
    if (options.syncAccess !== false) setBot((known) => ({ ...known, access }));
    return { ok: true };
  });
  const onResponseMode = vi.fn(async (mode: ResponseMode) => {
    responses.push(mode);
    if (refuseResponse) return false;
    setBot((known) => ({ ...known, response_mode: mode }));
    return true;
  });
  const view = renderPanel({
    initialTab: "share",
    getBot: bot,
    getUsers: users,
    models: options.models,
    onAccess,
    onResponseMode,
  });
  return {
    view,
    bot,
    setBot,
    users,
    setUsers,
    accesses,
    responses,
    onAccess,
    onResponseMode,
    refuseAccess: (value: boolean) => {
      refuseAccess = value;
    },
    failAccess: (reason: unknown) => {
      accessFailure = reason;
      refuseAccess = true;
    },
    refuseResponse: (value: boolean) => {
      refuseResponse = value;
    },
    releaseAccess: () => {
      accessGates.shift()?.();
    },
  };
}

beforeAll(() => {
  setLocale("en-US");
});

beforeEach(() => {
  setLocale("en-US");
  space.reset();
  space.holds = {};
  space.refuse = {};
  localStorage.clear();
});

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  history.replaceState(null, "", "/");
});

describe("the Bot settings home", () => {
  it("opens on the identity, instructions, and preference rows", async () => {
    space.bot.instructions = "Keep answers brief.";
    const view = renderPanel();

    expect(panel(view).getAttribute("data-bot-section")).toBe("info");
    expect(view.container.querySelector(".page__titles h1")?.textContent).toBe("Bot settings");
    expect(field(view, "bot_name").value).toBe("Scout");
    expect((field(view, "bot_instructions") as HTMLTextAreaElement).value).toBe(
      "Keep answers brief.",
    );
    expect(view.container.textContent).toContain("Memory");
    expect(view.container.textContent).toContain("Model");
    expect(view.container.textContent).toContain("My notifications");
    expect(view.container.textContent).toContain("Who can use it");
    expect(view.container.querySelector('[data-bot-tab="share"]')).toBeTruthy();
    expect(view.container.querySelector('[data-bot-tab="standing"]')).toBeTruthy();
    expect(view.container.textContent).toContain("Usage & runs");
    // Low-frequency tools and permissions stay folded until asked for.
    expect(view.container.querySelector("[data-bot-advanced-panel]")).toBeNull();
    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-tab="computer"]')).toBeTruthy(),
    );
    expect(view.container.textContent).toContain("Run Computer");
    expect(view.container.textContent).toContain("Tools & credentials");
    expect(view.container.textContent).toContain("Usage & runs");
    expect(view.container.textContent).toContain("Approval rules");
    expect(view.container.textContent).toContain("Automations");
  });

  it("keeps Advanced folded after returning from Usage & runs or Automations", async () => {
    const view = renderPanel();
    expect(view.container.querySelector("[data-bot-advanced-panel]")).toBeNull();

    for (const tab of ["activity", "standing"] as const) {
      const row = view.container.querySelector<HTMLButtonElement>(`[data-bot-tab="${tab}"]`);
      if (!row) throw new Error(`no ${tab} row`);
      flush(() => fireEvent.click(row));
      await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe(tab));
      const back = view.container.querySelector<HTMLButtonElement>("[data-bot-back]");
      if (!back) throw new Error("no back control");
      flush(() => fireEvent.click(back));
      await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("info"));
      expect(view.container.querySelector("[data-bot-advanced-panel]")).toBeNull();
      expect(
        view.container.querySelector("[data-bot-advanced]")?.getAttribute("aria-expanded"),
      ).toBe("false");
    }
  });

  it("keeps the home's labels, notes, and rows with the things they describe", async () => {
    const view = renderPanel({ bot: { ...space.bot, primary: true } });

    // The Primary note reads as part of the centred profile.
    const who = view.container.querySelector<HTMLElement>(".bot-settings__who");
    expect(who?.querySelector("[data-bot-primary-note]")?.textContent).toBe(t("bot.primary.note"));

    // Both form labels use the shared label and sit in the form above the cards.
    const form = view.container.querySelector<HTMLElement>(".bot-settings__form");
    expect(
      [...(form?.querySelectorAll(".field__label") ?? [])].map((label) => label.textContent),
    ).toEqual([t("bot.settings.description"), t("bot.settings.instructions")]);

    // The reading-voice explanation belongs to the voice row.
    expect(
      view.container.querySelector('[data-bot-row="voice"] [data-bot-voice-note]')?.textContent,
    ).toBe(t("bot.settings.voice.note"));

    // Tools & permissions is one full-width row in the same card as usage.
    const advanced = view.container.querySelector<HTMLButtonElement>("[data-bot-advanced]");
    if (!advanced) throw new Error("no tools disclosure");
    const card = advanced.closest<HTMLElement>(".bot-settings__group");
    expect(card?.querySelector('[data-bot-tab="activity"]')).toBeTruthy();
    flush(() => fireEvent.click(advanced));
    await waitFor(() => expect(card?.querySelector("[data-bot-advanced-panel]")).toBeTruthy());
    expect(card?.querySelector('[data-bot-tab="activity"]')).toBeTruthy();
  });

  it("hides who can use it and sends the access page home in a personal Local Deployment", () => {
    const view = renderPanel({ soloLocal: true, initialTab: "share" });
    expect(panel(view).getAttribute("data-bot-section")).toBe("info");
    expect(view.container.querySelector('[data-bot-tab="share"]')).toBeNull();
    expect(view.container.textContent).not.toContain("Who can use it");
    // Replies stay with notifications when there is no access page.
    const notifications = view.container.querySelector('[name="bot_notifications"]');
    const group = notifications?.closest(".bot-settings__group");
    expect(group?.querySelector('fieldset[aria-label="Group response mode"]')).toBeTruthy();
    view.unmount();

    // A phone section recorded before this Deployment also falls back home.
    history.pushState({ view: "bots", bot: space.bot.id, nehaBotSection: "share" }, "");
    const remembered = renderPanel({ soloLocal: true, mobile: true });
    expect(panel(remembered).getAttribute("data-bot-section")).toBe("info");
    expect(
      remembered.container.querySelector('fieldset[aria-label="Group response mode"]'),
    ).toBeTruthy();
  });

  it("keeps Personal Models available to a saved-private Bot after an unsaved sharing draft", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    const personal: Model = {
      ...base,
      id: "personal-1",
      name: "personal-1",
      display_name: "Personal One",
      scope: "personal",
      is_default: false,
    };
    space.bot.access = { kind: "owner_only" };
    space.bot.model = personal.id;
    const view = renderPanel({ mobile: true, initialTab: "share", models: [personal] });
    const everyone = view.getByRole("radio", {
      name: t("bot.access.everyone"),
    }) as HTMLInputElement;
    flush(() => fireEvent.click(everyone));
    await waitFor(() =>
      expect(view.container.textContent).toContain(t("bot.access.personalModelWarning")),
    );

    const back = view.container.querySelector<HTMLButtonElement>(".bot-panel__back");
    if (!back) throw new Error("no back control");
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("info"));
    const trigger = view.container.querySelector<HTMLButtonElement>(".bot-model__trigger");
    if (!trigger) throw new Error("no Model trigger");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".bot-model__picker")).toBeTruthy());
    const picker = document.querySelector<HTMLElement>(".bot-model__picker")!;
    expect(picker.textContent).toContain("Personal One");
  });

  it("shows saved memory and Personal Model notes only when access shares", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    const personal: Model = {
      ...base,
      id: "personal-1",
      name: "personal-1",
      display_name: "Personal One",
      scope: "personal",
      is_default: false,
    };
    space.bot.owner_memory_count = 2;
    space.bot.uses_personal_model = true;
    const view = renderPanel({ initialTab: "share", models: [personal] });

    // A private Bot stays quiet.
    expect(view.container.querySelector("[data-shared-memory-note]")).toBeNull();
    expect(view.container.querySelector("[data-personal-model-note]")).toBeNull();

    const everyone = view.getByRole("radio", {
      name: t("bot.access.everyone"),
    }) as HTMLInputElement;
    flush(() => fireEvent.click(everyone));

    await waitFor(() =>
      expect(view.container.querySelector("[data-shared-memory-note]")?.textContent).toContain(
        t("bot.share.memoryNote", { count: 2 }),
      ),
    );
    expect(view.container.querySelector("[data-personal-model-note]")?.textContent).toContain(
      t("bot.share.switchModel"),
    );

    // The Model switch opens the settings home where the Model lives.
    const switchModel = [...view.container.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === t("bot.share.switchModel"),
    );
    if (!switchModel) throw new Error("no switch-model control");
    flush(() => fireEvent.click(switchModel));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("info"));
    expect(view.container.querySelector(".bot-model__trigger")).toBeTruthy();

    // The memory action opens the Memory page.
    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="share"]') as HTMLButtonElement),
    );
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("share"));
    const memoryAction = [...view.container.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === t("bot.share.memoryAction"),
    );
    if (!memoryAction) throw new Error("no memory action control");
    flush(() => fireEvent.click(memoryAction));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("memory"));
  });

  it("omits Personal Models from the chooser when the Space policy disables them", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    const personal: Model = {
      ...base,
      id: "personal-1",
      name: "personal-1",
      display_name: "Personal One",
      scope: "personal",
      is_default: false,
    };
    const view = renderPanel({
      models: [...space.models, personal],
      allowPersonalProviders: false,
    });
    const trigger = view.container.querySelector<HTMLButtonElement>(".bot-model__trigger");
    if (!trigger) throw new Error("no Model trigger");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".bot-model__picker")).toBeTruthy());
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    expect(picker?.textContent).not.toContain("Personal One");
    expect(picker?.textContent).toContain(space.models[0]?.display_name ?? "");
  });

  it("saves the instructions when the editor loses focus and swaps Undo and Redo", async () => {
    space.bot.instructions = "Keep answers brief.";
    const onInstructions = vi.fn(async () => true);
    const view = renderPanel({ onInstructions });

    const instructions = field(view, "bot_instructions") as HTMLTextAreaElement;
    type(view, "bot_instructions", "Keep answers brief.\nUse one example.");
    leave(view, "bot_instructions");
    expect(instructions.value).toBe("Keep answers brief.\nUse one example.");

    await waitFor(() =>
      expect(onInstructions).toHaveBeenLastCalledWith("Keep answers brief.\nUse one example."),
    );
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-instructions-saved]")?.textContent).toContain(
        "Saved",
      ),
    );
    const undo = view.container.querySelector<HTMLButtonElement>("[data-bot-instructions-undo]");
    expect(undo?.textContent).toBe("Undo");

    flush(() => fireEvent.click(undo as HTMLButtonElement));
    await waitFor(() => expect(onInstructions).toHaveBeenLastCalledWith("Keep answers brief."));
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-instructions-undo]")?.textContent).toBe(
        "Redo",
      ),
    );

    flush(() =>
      fireEvent.click(
        view.container.querySelector("[data-bot-instructions-undo]") as HTMLButtonElement,
      ),
    );
    await waitFor(() =>
      expect(onInstructions).toHaveBeenLastCalledWith("Keep answers brief.\nUse one example."),
    );
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-instructions-undo]")?.textContent).toBe(
        "Undo",
      ),
    );
  });

  it("keeps the typed instructions when the Space refuses the save", async () => {
    space.bot.instructions = "Keep answers brief.";
    const onInstructions = vi.fn(async () => false);
    const view = renderPanel({ onInstructions });

    const instructions = field(view, "bot_instructions") as HTMLTextAreaElement;
    type(view, "bot_instructions", "Say less.");
    leave(view, "bot_instructions");

    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-instructions-error]")).toBeTruthy(),
    );
    expect(instructions.value).toBe("Say less.");
  });

  it("renames the Bot on blur and never sends an empty name", async () => {
    const onRename = vi.fn(async () => true);
    const view = renderPanel({ onRename });

    type(view, "bot_name", "Nova");
    leave(view, "bot_name");
    expect(onRename).toHaveBeenCalledWith("Nova");

    await waitFor(() => expect(field(view, "bot_name").disabled).toBe(false));
    type(view, "bot_name", "");
    leave(view, "bot_name");
    expect(onRename).toHaveBeenCalledTimes(1);
    expect(view.container.textContent).toContain("Give the Bot a name.");
  });

  it("puts the name back when the Space refuses the rename", async () => {
    const view = renderPanel({ onRename: vi.fn(async () => false) });

    type(view, "bot_name", "Nova");
    leave(view, "bot_name");

    await waitFor(() => expect(field(view, "bot_name").value).toBe("Scout"));
  });

  it("folds the owner-only actions into the more menu", async () => {
    const onRequestDelete = vi.fn();
    const view = renderPanel({ onRequestDelete });
    const trigger = view.container.querySelector<HTMLButtonElement>("[data-bot-more] button");
    expect(trigger).toBeTruthy();
    flush(() => fireEvent.click(trigger as HTMLButtonElement));
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll('[role="menuitem"]').length).toBeGreaterThan(0),
    );
    const labels = [...view.baseElement.querySelectorAll('[role="menuitem"]')].map(
      (item) => item.textContent,
    );
    expect(labels).not.toContain("Set as Primary Bot");
    expect(labels).toContain("Manage plugins");
    expect(labels).toContain("Delete Bot");
    const remove = [
      ...view.baseElement.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'),
    ].find((item) => item.textContent === "Delete Bot");
    flush(() => fireEvent.click(remove as HTMLButtonElement));
    expect(onRequestDelete).toHaveBeenCalled();
  });

  it("shows a Bot shared with another User read-only", () => {
    const view = renderPanel({ bot: { ...space.bot, owner: "u2" } });

    expect(view.container.querySelector('[name="bot_name"]')).toBeNull();
    expect(view.container.querySelector("[data-bot-picture]")).toBeNull();
    expect(view.container.querySelector("[data-bot-more]")).toBeNull();
    expect(view.container.textContent).toContain("No instructions.");
  });

  it("opens a detail page and steps back to the home", async () => {
    const view = renderPanel();

    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="memory"]') as HTMLButtonElement),
    );
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("memory"));
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-page="memory"] h2')?.textContent).toBe(
        "Memory",
      ),
    );

    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-back]") as HTMLButtonElement),
    );
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("info"));
    expect(view.container.querySelector(".page__titles h1")?.textContent).toBe("Bot settings");
  });

  it("steps a detail page back with Escape", async () => {
    const view = renderPanel();
    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="memory"]') as HTMLButtonElement),
    );
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("memory"));

    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("info"));
  });

  it("reports how many memories the Bot keeps", () => {
    const view = renderPanel({
      memories: {
        used: { rule: 0, note: 0 },
        limits: { rule: 4096, note: 4096 },
        entries: [
          {
            memory: "m1",
            kind: "note",
            scope: "owner",
            scope_id: null,
            author: "u1",
            author_bot: false,
            text: "One",
            size: 3,
            removable: true,
            readable: true,
            source_kind: "message",
            source: "h1",
          },
          {
            memory: "m2",
            kind: "note",
            scope: "owner",
            scope_id: null,
            author: "u1",
            author_bot: false,
            text: "Two",
            size: 3,
            removable: true,
            readable: true,
            source_kind: "message",
            source: "h1",
          },
        ],
      },
    });
    expect(view.container.querySelector('[data-bot-tab="memory"]')?.textContent).toContain(
      "2 entries",
    );
  });

  it("explains beside the Bot that the Primary Bot manages the Space", () => {
    const primary = renderPanel({ bot: { ...space.bot, primary: true } });
    expect(primary.container.querySelector("[data-bot-primary-note]")?.textContent).toContain(
      "let it manage your Bots, Groups, and Boards",
    );
    cleanup();
    const other = renderPanel();
    expect(other.container.querySelector("[data-bot-primary-note]")).toBeNull();
  });

  it("hides the access editor and Delete action for the Primary Bot", async () => {
    const view = renderPanel({ bot: { ...space.bot, primary: true }, initialTab: "share" });
    expect(panel(view).getAttribute("data-bot-section")).toBe("info");
    expect(view.container.querySelector('[data-bot-tab="share"]')).toBeNull();
    expect(view.container.textContent).not.toContain("Who can use it");
    expect(view.container.querySelector("[data-bot-primary-shared]")).toBeNull();

    const trigger = view.container.querySelector<HTMLButtonElement>("[data-bot-more] button");
    flush(() => fireEvent.click(trigger as HTMLButtonElement));
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll('[role="menuitem"]').length).toBeGreaterThan(0),
    );
    const labels = [...view.baseElement.querySelectorAll('[role="menuitem"]')].map((item) =>
      item.textContent?.trim(),
    );
    expect(labels).toContain("Manage plugins");
    expect(labels).not.toContain("Delete Bot");
    expect(labels).not.toContain("Set as Primary Bot");
    expect(labels).not.toContain("Primary Bot");
  });

  it("offers Share as template below Who can use it to the owner", () => {
    const onShareAsTemplate = vi.fn();
    const view = renderPanel({ onShareAsTemplate });
    const share = view.container.querySelector<HTMLButtonElement>("[data-bot-share-template]");
    if (!share) throw new Error("no Share as template row");
    expect(share.textContent).toContain("Share as template");
    expect(share.textContent).toContain(
      "Create a clean, static copy others can import as a new Bot.",
    );
    const access = view.container.querySelector('[data-bot-tab="share"]');
    if (!access) throw new Error("no Who can use it row");
    expect(access.compareDocumentPosition(share) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    flush(() => fireEvent.click(share));
    expect(onShareAsTemplate).toHaveBeenCalledWith(space.bot);
  });

  it("hides Share as template for the Primary Bot and for a reader who is not the owner", () => {
    const onShareAsTemplate = vi.fn();
    const primary = renderPanel({
      bot: { ...space.bot, primary: true },
      onShareAsTemplate,
    });
    expect(primary.container.querySelector("[data-bot-share-template]")).toBeNull();
    cleanup();

    const shared = renderPanel({
      bot: { ...space.bot, owner: "u2" },
      onShareAsTemplate,
    });
    expect(shared.container.querySelector("[data-bot-share-template]")).toBeNull();
    expect(shared.container.querySelector("[data-bot-more]")).toBeNull();
  });

  it("puts Share as template in the more menu before Delete and keeps it off the Primary Bot", async () => {
    const onShareAsTemplate = vi.fn();
    const view = renderPanel({ onShareAsTemplate });
    const trigger = view.container.querySelector<HTMLButtonElement>("[data-bot-more] button");
    flush(() => fireEvent.click(trigger as HTMLButtonElement));
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll('[role="menuitem"]').length).toBeGreaterThan(0),
    );
    const items = [...view.baseElement.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
    const labels = items.map((item) => item.textContent);
    expect(labels).toContain("Share as template");
    expect(labels.indexOf("Share as template")).toBeLessThan(labels.indexOf("Delete Bot"));
    const share = items.find((item) => item.textContent === "Share as template");
    flush(() => fireEvent.click(share as HTMLButtonElement));
    expect(onShareAsTemplate).toHaveBeenCalledWith(space.bot);
    cleanup();

    const primary = renderPanel({
      bot: { ...space.bot, primary: true },
      onShareAsTemplate,
    });
    const primaryTrigger =
      primary.container.querySelector<HTMLButtonElement>("[data-bot-more] button");
    flush(() => fireEvent.click(primaryTrigger as HTMLButtonElement));
    await waitFor(() =>
      expect(primary.baseElement.querySelectorAll('[role="menuitem"]').length).toBeGreaterThan(0),
    );
    const primaryLabels = [...primary.baseElement.querySelectorAll('[role="menuitem"]')].map(
      (item) => item.textContent,
    );
    expect(primaryLabels).not.toContain("Share as template");
  });

  it("shows the public template link with copy, QR, publish time, and update for the owner", async () => {
    const onShareAsTemplate = vi.fn();
    const view = renderPanel({
      publicPagesEnabled: true,
      templateLink: activeTemplateLink(),
      onShareAsTemplate,
    });
    const section = view.container.querySelector<HTMLElement>("[data-bot-template-link]");
    if (!section) throw new Error("no public template link section");
    expect(section.getAttribute("data-bot-template-link")).toBe("active");
    expect(section.querySelector(".bot-template-link__address")?.textContent).toBe(
      "https://pages.example/t/token-1",
    );
    expect(section.querySelector(".bot-template-link__qr")).toBeTruthy();
    expect(section.querySelector(".bot-template-link__qr")?.getAttribute("aria-label")).toBe(
      "QR code for the public template link",
    );
    expect(section.querySelector(".copy-button")?.getAttribute("aria-label")).toBe("Copy link");
    expect(section.textContent).toContain("Public template link");
    expect(section.textContent).toContain(
      "Anyone with the link can view this template and import it as a new Bot.",
    );
    expect(section.textContent).toContain(`Published ${dateTimeLabel("2026-01-02T03:04:00.000Z")}`);
    // The section follows Share as template, which stays the curation entry.
    const share = view.container.querySelector("[data-bot-share-template]");
    expect(share).toBeTruthy();
    expect(
      (share?.compareDocumentPosition(section) ?? 0) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();

    const update = [...section.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent === "Update template",
    );
    if (!update) throw new Error("no Update template action");
    flush(() => fireEvent.click(update));
    expect(onShareAsTemplate).toHaveBeenCalledWith(space.bot);
  });

  it("revokes the public template link after a two-step confirmation", async () => {
    const [link, setLink] = createSignal<BotTemplateStatusResult | null>(activeTemplateLink());
    const onTemplateLinkChanged = vi.fn(async () => {
      setLink(revokedTemplateLink());
    });
    const view = renderPanel({
      publicPagesEnabled: true,
      templateLink: () => link(),
      onShareAsTemplate: vi.fn(),
      onTemplateLinkChanged,
    });
    const section = () => view.container.querySelector<HTMLElement>("[data-bot-template-link]");
    const revokeTrigger = () =>
      [...(section()?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
        (button) => button.textContent === "Revoke link",
      );
    const trigger = revokeTrigger();
    if (!trigger) throw new Error("no Revoke link action");
    flush(() => fireEvent.click(trigger));

    const confirmation = view.container.querySelector<HTMLFieldSetElement>(".inline-confirm");
    if (!confirmation) throw new Error("no revoke confirmation");
    expect(confirmation.querySelector("legend")?.textContent).toBe(
      "The link stops working for anyone who has it. The Bot and its template draft stay.",
    );
    const buttons = [...confirmation.querySelectorAll<HTMLButtonElement>("button")];
    expect(buttons.map((button) => button.textContent)).toEqual(["Cancel", "Revoke link"]);
    await waitFor(() => expect(document.activeElement).toBe(buttons[0]));

    // Cancel leaves the link alone and returns the trigger.
    flush(() => fireEvent.click(buttons[0] as HTMLButtonElement));
    expect(view.container.querySelector(".inline-confirm")).toBeNull();
    expect(space.templateLinkRevokes).toEqual([]);
    expect(onTemplateLinkChanged).not.toHaveBeenCalled();

    const again = revokeTrigger();
    if (!again) throw new Error("no Revoke link action after Cancel");
    flush(() => fireEvent.click(again));
    const armed = view.container.querySelector<HTMLFieldSetElement>(".inline-confirm");
    const confirm = [...(armed?.querySelectorAll<HTMLButtonElement>("button") ?? [])].pop();
    if (!confirm) throw new Error("no confirm action");
    flush(() => fireEvent.click(confirm));

    await waitFor(() => expect(onTemplateLinkChanged).toHaveBeenCalledWith(space.bot.id));
    expect(space.asked).toContain("bot_template_revoke");
    expect(space.templateLinkRevokes).toEqual([space.bot.id]);
    await waitFor(() => expect(section()?.getAttribute("data-bot-template-link")).toBe("revoked"));
    expect(section()?.querySelector(".bot-template-link__address")).toBeNull();
    expect(section()?.querySelector(".bot-template-link__qr")).toBeNull();
    expect(section()?.querySelector(".copy-button")).toBeNull();
    expect(section()?.textContent).toContain("Revoked");
    expect(section()?.textContent).toContain(
      "This Bot's public template link was revoked. Share it as a template again to publish a new link.",
    );
    // The Share as template row remains the way to publish again.
    expect(view.container.querySelector("[data-bot-share-template]")).toBeTruthy();
  });

  it("reports a failed revoke on the link row and keeps the link", async () => {
    space.refuse.bot_template_revoke = new Error("refused");
    const onTemplateLinkChanged = vi.fn();
    const view = renderPanel({
      publicPagesEnabled: true,
      templateLink: activeTemplateLink(),
      onShareAsTemplate: vi.fn(),
      onTemplateLinkChanged,
    });
    const trigger = [...view.container.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent === "Revoke link",
    );
    if (!trigger) throw new Error("no Revoke link action");
    flush(() => fireEvent.click(trigger));
    const confirm = [
      ...(view.container.querySelectorAll<HTMLButtonElement>(".inline-confirm button") ?? []),
    ].find((button) => button.textContent === "Revoke link");
    if (!confirm) throw new Error("no confirm action");
    flush(() => fireEvent.click(confirm));

    await waitFor(() =>
      expect(view.container.querySelector("[data-template-link-error]")?.textContent).toBe(
        "The public link could not be revoked.",
      ),
    );
    expect(onTemplateLinkChanged).not.toHaveBeenCalled();
    expect(
      view.container
        .querySelector("[data-bot-template-link]")
        ?.getAttribute("data-bot-template-link"),
    ).toBe("active");
    expect(view.container.querySelector(".bot-template-link__qr")).toBeTruthy();
  });

  it("shows a revoked link without its old URL, QR, copy, or revoke", () => {
    const view = renderPanel({
      publicPagesEnabled: true,
      templateLink: revokedTemplateLink(),
      onShareAsTemplate: vi.fn(),
    });
    const section = view.container.querySelector<HTMLElement>("[data-bot-template-link]");
    if (!section) throw new Error("no revoked template link section");
    expect(section.getAttribute("data-bot-template-link")).toBe("revoked");
    expect(section.textContent).toContain("Revoked");
    expect(section.querySelector(".bot-template-link__address")).toBeNull();
    expect(section.querySelector(".bot-template-link__qr")).toBeNull();
    expect(section.querySelector(".copy-button")).toBeNull();
    expect(section.querySelector(".inline-confirm")).toBeNull();
    expect(section.textContent).not.toContain("Revoke link");
    expect(view.container.querySelector("[data-bot-share-template]")).toBeTruthy();
  });

  it("shows no link section before the first publish", () => {
    const view = renderPanel({
      publicPagesEnabled: true,
      templateLink: { bot: space.bot.id },
      onShareAsTemplate: vi.fn(),
    });
    expect(view.container.querySelector("[data-bot-template-link]")).toBeNull();
    expect(view.container.querySelector("[data-bot-share-template]")).toBeTruthy();
  });

  it("hides the link section on a Local Space, for the Primary Bot, and for another reader", () => {
    const onShareAsTemplate = vi.fn();
    const local = renderPanel({
      publicPagesEnabled: false,
      templateLink: activeTemplateLink(),
      onShareAsTemplate,
    });
    expect(local.container.querySelector("[data-bot-template-link]")).toBeNull();
    expect(local.container.querySelector(".bot-template-link__qr")).toBeNull();
    expect(local.container.textContent).not.toContain("Revoke link");
    expect(local.container.textContent).not.toContain("Update template");
    cleanup();

    const primary = renderPanel({
      bot: { ...space.bot, primary: true },
      publicPagesEnabled: true,
      templateLink: activeTemplateLink(),
      onShareAsTemplate,
    });
    expect(primary.container.querySelector("[data-bot-template-link]")).toBeNull();
    cleanup();

    const other = renderPanel({
      bot: { ...space.bot, owner: "u2" },
      publicPagesEnabled: true,
      templateLink: activeTemplateLink(),
      onShareAsTemplate,
    });
    expect(other.container.querySelector("[data-bot-template-link]")).toBeNull();
  });

  it("offers to take back an earlier share on the Primary Bot in one press", async () => {
    const onAccess = vi.fn(async (): Promise<WriteOutcome> => ({ ok: true }));
    const view = renderPanel({
      bot: {
        ...space.bot,
        primary: true,
        access: { kind: "named", users: ["u2"] },
      },
      onAccess,
    });
    const block = view.container.querySelector<HTMLElement>("[data-bot-primary-shared]");
    if (!block) throw new Error("no primary share block");
    expect(block.textContent).toContain(
      "This Primary Bot keeps an earlier share setting. Take it back so only you can use it.",
    );
    const reclaim = block.querySelector<HTMLButtonElement>("button");
    if (!reclaim) throw new Error("no reclaim button");
    flush(() => fireEvent.click(reclaim));
    await waitFor(() => expect(onAccess).toHaveBeenCalledWith({ kind: "owner_only" }));
    // The accepted write is the result even if the Bot prop still holds the
    // earlier range because its follow-up read has not landed.
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-primary-shared]")).toBeNull(),
    );
    expect(view.container.querySelector("[data-bot-access-error]")).toBeNull();
  });

  it("keeps a refused Primary Bot withdrawal beside its control", async () => {
    const refused = new ProtocolError("forbidden", "only the owner changes sharing");
    const onAccess = vi.fn(async (): Promise<WriteOutcome> => ({ ok: false, error: refused }));
    const view = renderPanel({
      bot: {
        ...space.bot,
        primary: true,
        access: { kind: "named", users: ["u2"] },
      },
      users: spaceUsers(member("u2", "Grace")),
      onAccess,
    });
    const block = view.container.querySelector<HTMLElement>("[data-bot-primary-shared]");
    if (!block) throw new Error("no primary share block");
    const reclaim = block.querySelector<HTMLButtonElement>("button");
    if (!reclaim) throw new Error("no reclaim button");
    flush(() => fireEvent.click(reclaim));

    const error = await waitFor(() => botAccessError(view));
    expect(error.getAttribute("role")).toBe("alert");
    expect(error.textContent).toBe(
      t("bot.access.save.error", {
        reason: t("error.permission"),
        access: "Specific members: Grace",
      }),
    );
    expect(view.container.querySelector(".bot-panel .page__error")).toBeNull();
    expect(block.querySelector<HTMLButtonElement>("button")?.disabled).toBe(false);
  });
});

describe("the Bot's Home Computer", () => {
  const localComputer = (overrides: Partial<Computer> = {}): Computer => ({
    id: "p1",
    owner: "u1",
    kind: "local",
    online: true,
    workspace: "/work",
    name: "Studio Laptop",
    sharing: "exclusive",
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
    sandboxed: false,
    ...overrides,
  });

  it("warns about an unpaired Home Computer and opens the move flow", async () => {
    const unpaired = localComputer({ paired: false, online: true });
    const other = localComputer({
      id: "p9",
      name: "Travel Laptop",
      paired: true,
      online: false,
    });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer: unpaired,
      computers: [unpaired, other],
    });

    const warning = view.container.querySelector<HTMLElement>("[data-bot-unpaired]");
    if (!warning) throw new Error("no unpaired Computer warning");
    expect(warning.textContent).toContain(
      "This Bot's computer is no longer paired with this Space.",
    );

    // The home's Computer row also refuses to present the machine as runnable.
    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-tab="computer"]')).toBeTruthy(),
    );
    expect(view.container.querySelector('[data-bot-tab="computer"]')?.textContent).toContain(
      "Not paired",
    );

    // The banner's direct entry opens the Computer page, where the existing
    // move control lists the other paired Computer.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Move computer" })));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("computer"));
    const detail = await waitFor(() => {
      const page = view.container.querySelector<HTMLElement>('[data-bot-page="computer"]');
      if (!page) throw new Error("no Computer page");
      return page;
    });
    expect(detail.textContent).toContain("Not paired");
    expect(detail.textContent).not.toContain("Online");
    const target = detail.querySelector<HTMLSelectElement>('select[name="move_target"]');
    expect([...(target?.options ?? [])].map((option) => option.value)).toEqual(["", "p9"]);
  });

  it("shows no unpaired warning for a paired Home Computer", () => {
    const paired = localComputer({ paired: true });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer: paired,
      computers: [paired],
    });
    expect(view.container.querySelector("[data-bot-unpaired]")).toBeNull();
    expect(view.queryByRole("button", { name: "Move computer" })).toBeNull();
  });

  it("keeps the warning when only the refreshed Computer list says unpaired", () => {
    const stale = localComputer({ paired: true, online: true });
    const refreshed = localComputer({ paired: false, online: false });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer: stale,
      computers: [refreshed],
    });
    expect(view.container.querySelector("[data-bot-unpaired]")).toBeTruthy();
  });

  it("shows local tools from the Bot's Computer and opens that Computer's settings", async () => {
    const onOpenComputerSettings = vi.fn();
    const computer = localComputer({
      mcp_servers: [
        { name: "alpha", state: "running", tool_count: 3 },
        { name: "beta", state: "idle" },
      ],
    });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer,
      computers: [computer],
      onOpenComputerSettings,
    });
    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-tab="tools"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="tools"]') as HTMLButtonElement),
    );
    const group = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(".bot-tools-computer");
      if (!found) throw new Error("no local tools group");
      return found;
    });
    expect(group.textContent).toContain("Local tools from Studio Laptop");
    expect(group.textContent).toContain("alpha");
    expect(group.textContent).toContain("Running");
    expect(group.textContent).toContain("3 tools");
    expect(group.textContent).toContain("beta");
    expect(group.textContent).toContain("Idle");
    expect(group.textContent).toContain("Tool count unavailable");
    // The Space's own plugins stay above the Computer's local tools.
    expect(view.container.textContent).toContain("Manage plugins");
    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Open Studio Laptop settings" })),
    );
    expect(onOpenComputerSettings).toHaveBeenCalledWith("p1");
  });

  it("keeps the local-tools group hidden when the Computer reported no MCP servers", async () => {
    const computer = localComputer({ mcp_servers: [] });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer,
      computers: [computer],
    });
    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-tab="tools"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="tools"]') as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".bot-panel")?.getAttribute("data-bot-section")).toBe(
        "tools",
      ),
    );
    expect(view.container.querySelector(".bot-tools-computer")).toBeNull();
    expect(view.container.textContent).not.toContain("Local tools from");
  });

  it("shows a refused local MCP configuration with a link into the Computer's settings", async () => {
    const onOpenComputerSettings = vi.fn();
    const computer = localComputer({
      mcp_servers: [],
      mcp_error: "mcp.json must be private to its owner (run `chmod 600 /home/ada/.neha/mcp.json`)",
    });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer,
      computers: [computer],
      onOpenComputerSettings,
    });
    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-tab="tools"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="tools"]') as HTMLButtonElement),
    );
    const group = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(".bot-tools-computer");
      if (!found) throw new Error("no local tools group");
      return found;
    });
    expect(group.querySelector(".bot-tools-computer__error")?.textContent).toBe(
      "The Computer's MCP configuration was refused: the MCP configuration must be private to its owner",
    );
    expect(group.textContent).not.toContain("mcp.json");
    expect(group.textContent).not.toContain("/home/ada");
    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Open Studio Laptop settings" })),
    );
    expect(onOpenComputerSettings).toHaveBeenCalledWith("p1");
  });
});

describe("sharing a Bot with Specific members", () => {
  it("does not treat a missing access result as an accepted save", async () => {
    // JavaScript callers can still return nothing; only an explicit successful
    // outcome is the write result the panel may call saved.
    const onAccess = vi.fn(() => undefined as unknown as WriteOutcome);
    const view = renderPanel({
      initialTab: "share",
      users: spaceUsers(member("u2", "Grace")),
      onAccess,
    });
    flush(() => fireEvent.click(accessRadio(view, "everyone")));
    await waitFor(() => expect(saveAccessButton(view).disabled).toBe(false));
    flush(() => fireEvent.click(saveAccessButton(view)));

    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-access-error]")).toBeTruthy(),
    );
    expect(onAccess).toHaveBeenCalledWith({ kind: "everyone" });
    expect(view.container.querySelector("[data-bot-access-saved]")).toBeNull();
  });

  it("keeps picker changes in the draft until Done and only saves after acceptance", async () => {
    const live = renderLive({
      users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")),
    });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
        t("bot.access.named.choose"),
      ),
    );
    expect(saveAccessButton(live.view).disabled).toBe(true);

    // The owner is never offered, and the picker only fills the draft: Cancel
    // closes it without moving the draft or writing to the Space.
    openPicker(live.view);
    expect(document.querySelector('input[name="access_user_u1"]')).toBeNull();
    expect(pickerButton(t("bot.access.picker.done")).disabled).toBe(true);
    flush(() => fireEvent.click(pickerCheckbox("u2")));
    flush(() => fireEvent.click(pickerButton(t("common.cancel"))));
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      t("bot.access.named.choose"),
    );
    expect(saveAccessButton(live.view).disabled).toBe(true);
    expect(live.accesses).toEqual([]);

    openPicker(live.view);
    flush(() => fireEvent.click(pickerCheckbox("u2")));
    expect(live.accesses).toEqual([]);
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>("[data-bot-picker-done]")!),
    );
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      "Grace",
    );
    expect(live.accesses).toEqual([]);
    expect(saveAccessButton(live.view).disabled).toBe(false);

    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "named", users: ["u2"] }]));
    await waitFor(() => expect(live.bot().access).toEqual({ kind: "named", users: ["u2"] }));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(true));
  });

  it("searches Members, dedupes by account id, and keeps same-named accounts", async () => {
    const users = spaceUsers(member("u2", "Grace"), member("u4", "Grace"), member("u3", "Linus"));
    // The same account twice in the read is still one row; two accounts that
    // share a display name are two rows and two picks.
    const live = renderLive({ users: [...users, member("u2", "Grace")] });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    openPicker(live.view);
    expect(document.querySelectorAll('input[name="access_user_u2"]')).toHaveLength(1);
    expect(document.querySelector('input[name="access_user_u4"]')).toBeTruthy();
    expect(document.querySelector('input[name="access_user_u3"]')).toBeTruthy();
    expect(document.querySelector('input[name="access_user_u1"]')).toBeNull();

    const search = picker().querySelector<HTMLInputElement>(
      'input[name="bot_access_member_search"]',
    );
    if (!search) throw new Error("no member search field");
    flush(() => fireEvent.input(search, { target: { value: "lin" } }));
    await waitFor(() =>
      expect(document.querySelector('input[name="access_user_u3"]')).toBeTruthy(),
    );
    expect(document.querySelector('input[name="access_user_u2"]')).toBeNull();
    flush(() => fireEvent.input(search, { target: { value: "nobody" } }));
    await waitFor(() => expect(picker().textContent).toContain(t("bot.access.picker.noMatch")));
    expect(pickerButton(t("bot.access.picker.done")).disabled).toBe(true);
    flush(() => fireEvent.input(search, { target: { value: "" } }));
    flush(() => fireEvent.click(pickerCheckbox("u2")));
    flush(() => fireEvent.click(pickerCheckbox("u4")));
    expect(picker().textContent).toContain(t("bot.access.picker.selected", { count: 2 }));
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>("[data-bot-picker-done]")!),
    );
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      "Grace, Grace",
    );

    // A third pick is summarised by count, and all three ids reach the Space.
    openPicker(live.view);
    flush(() => fireEvent.click(pickerCheckbox("u3")));
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>("[data-bot-picker-done]")!),
    );
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      t("bot.access.named.more", { names: "Grace, Grace", count: 3 }),
    );
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() =>
      expect(live.accesses).toEqual([{ kind: "named", users: ["u2", "u3", "u4"] }]),
    );
  });

  it("shows an empty picker when the Space has no other Member", async () => {
    const live = renderLive({ users: spaceUsers() });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    openPicker(live.view);
    expect(picker().textContent).toContain(t("bot.access.named.empty"));
    expect(pickerButton(t("bot.access.picker.done")).disabled).toBe(true);
    flush(() => fireEvent.click(pickerButton(t("common.cancel"))));
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(saveAccessButton(live.view).disabled).toBe(true);
  });

  it("recalculates the draft and picker when a Member leaves the Space", async () => {
    const live = renderLive({
      bot: { ...space.bot, access: { kind: "named", users: ["u2", "u3"] } },
      users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")),
    });
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
        "Grace, Linus",
      ),
    );
    expect(saveAccessButton(live.view).disabled).toBe(true);

    openPicker(live.view);
    expect(picker().textContent).toContain(t("bot.access.picker.selected", { count: 2 }));
    live.setUsers(spaceUsers(member("u2", "Grace")));
    await waitFor(() =>
      expect(picker().textContent).toContain(t("bot.access.picker.selected", { count: 1 })),
    );
    expect(document.querySelector('input[name="access_user_u3"]')).toBeNull();
    flush(() =>
      fireEvent.click(document.querySelector<HTMLButtonElement>("[data-bot-picker-done]")!),
    );
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      "Grace",
    );
    // The server still holds the departed id, but it is not a current Member:
    // pruning the draft does not create a change the owner needs to save.
    expect(saveAccessButton(live.view).disabled).toBe(true);
    expect(live.accesses).toEqual([]);
    openPicker(live.view);
    expect(document.querySelector('input[name="access_user_u2"]')).toBeTruthy();
    expect(document.querySelector('input[name="access_user_u3"]')).toBeNull();
    flush(() => fireEvent.click(pickerButton(t("common.cancel"))));
  });

  it("keeps the draft and names the server range when saving fails, then retries", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    pickMembers(live.view, ["u2"]);
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    live.refuseAccess(true);
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save"));
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(botAccessError(live.view)).toBeTruthy());
    const refusedMessage = t("bot.access.save.error", {
      reason: t("error.permission"),
      access: t("bot.access.onlyYou"),
    });
    expect(botAccessError(live.view).getAttribute("role")).toBe("alert");
    expect(botAccessError(live.view).textContent).toBe(refusedMessage);
    expect(botAccessError(live.view).textContent).not.toContain(t("bot.access.ownerOnly"));
    expect(live.view.container.querySelector("[data-bot-access-saved]")).toBeNull();
    expect(live.bot().access).toEqual({ kind: "owner_only" });
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      "Grace",
    );
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save.retry"));
    expect(saveAccessButton(live.view).disabled).toBe(false);

    // The Group reply write succeeds independently: it neither saves the range
    // nor clears the access failure or the unsaved members.
    const modes = () => [
      ...live.view.container.querySelectorAll<HTMLButtonElement>(
        'fieldset[aria-label="Group response mode"] button',
      ),
    ];
    flush(() => fireEvent.click(modes()[1] as HTMLButtonElement));
    await waitFor(() => expect(live.bot().response_mode).toBe("all"));
    await waitFor(() => expect(modes()[1]?.getAttribute("aria-pressed")).toBe("true"));
    expect(live.accesses).toEqual([{ kind: "named", users: ["u2"] }]);
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save.retry"));
    expect(botAccessError(live.view).textContent).toBe(refusedMessage);
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      "Grace",
    );

    live.refuseAccess(false);
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.bot().access).toEqual({ kind: "named", users: ["u2"] }));
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-error]")).toBeNull(),
    );
    expect(saveAccessButton(live.view).disabled).toBe(true);
  });

  it("keeps a refused draft's reason across an external range read and a refused unrelated write", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    pickMembers(live.view, ["u2"]);
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    live.refuseAccess(true);
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(botAccessError(live.view)).toBeTruthy());

    // Another client moves the range. The dirty selection stays, and the old
    // refusal remains with the new current range rather than becoming a Banner.
    live.setBot((known) => ({ ...known, access: { kind: "everyone" } }));
    await waitFor(() =>
      expect(botAccessError(live.view).textContent).toBe(
        t("bot.access.save.error", {
          reason: t("error.permission"),
          access: t("bot.access.everyone"),
        }),
      ),
    );
    expect(accessRadio(live.view, "named").checked).toBe(true);
    expect(saveAccessButton(live.view).disabled).toBe(true);

    live.refuseResponse(true);
    const group = live.view.container.querySelector<HTMLElement>(
      'fieldset[aria-label="Group response mode"]',
    );
    if (!group) throw new Error("no Group response mode");
    const all = group.querySelectorAll<HTMLButtonElement>("button")[1];
    if (!all) throw new Error("no all-Members response choice");
    flush(() => fireEvent.click(all));
    await waitFor(() => expect(live.responses).toEqual(["all"]));
    await waitFor(() =>
      expect(
        group.querySelectorAll<HTMLButtonElement>("button")[1]?.getAttribute("aria-pressed"),
      ).toBe("false"),
    );
    expect(botAccessError(live.view).textContent).toContain(t("error.permission"));
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      "Grace",
    );
  });

  it("clears a refused draft when the owner returns to the current range", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    pickMembers(live.view, ["u2"]);
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    live.refuseAccess(true);
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(botAccessError(live.view)).toBeTruthy());

    flush(() => fireEvent.click(accessRadio(live.view, "owner_only")));
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-error]")).toBeNull(),
    );
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save"));
    expect(saveAccessButton(live.view).disabled).toBe(true);
  });

  it.each([
    { key: "bot.access.missing" },
    "bot_sharing_failed",
    "Error: E_BOT_SHARING",
    new ProtocolError("internal_failure", "E_BOT_SHARING"),
  ])("uses a calm fallback instead of an unknown refusal or code (%#)", async (reason) => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    live.failAccess(reason);
    flush(() => fireEvent.click(saveAccessButton(live.view)));

    const error = await waitFor(() => botAccessError(live.view));
    expect(error.textContent).toBe(
      t("bot.access.save.error.fallback", { access: t("bot.access.onlyYou") }),
    );
    expect(error.textContent).not.toContain("bot.access.");
    expect(error.textContent).not.toContain("bot_sharing_failed");
    expect(error.textContent).not.toContain("E_BOT_SHARING");
    expect(error.textContent).not.toContain("undefined");
  });

  it("follows a revoke while the draft is clean and keeps a draft the owner changed", async () => {
    const live = renderLive({
      bot: { ...space.bot, access: { kind: "named", users: ["u2", "u3"] } },
      users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")),
    });
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
        "Grace, Linus",
      ),
    );

    // Another client withdraws the share: a clean draft follows the Space.
    live.setBot((known) => ({ ...known, access: { kind: "owner_only" } }));
    await waitFor(() => expect(accessRadio(live.view, "owner_only").checked).toBe(true));
    expect(live.view.container.querySelector("[data-bot-access-pick]")).toBeNull();
    expect(saveAccessButton(live.view).disabled).toBe(true);

    // The owner starts a new named draft; a later server change no longer
    // replaces what they chose.
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-pick]")).toBeTruthy(),
    );
    pickMembers(live.view, ["u2"]);
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(saveAccessButton(live.view).disabled).toBe(false);
    live.setBot((known) => ({ ...known, access: { kind: "everyone" } }));
    await waitFor(() => expect(live.bot().access).toEqual({ kind: "everyone" }));
    expect(accessRadio(live.view, "named").checked).toBe(true);
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      "Grace",
    );
    // The kept selection predates the Space's newer range. It stays visible,
    // but Done must confirm it again before it may replace that range.
    expect(saveAccessButton(live.view).disabled).toBe(true);
  });

  it("closes an open picker and discards its uncommitted choice when access changes", async () => {
    const live = renderLive({
      bot: { ...space.bot, access: { kind: "named", users: ["u2"] } },
      users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")),
    });
    openPicker(live.view);
    flush(() => fireEvent.click(pickerCheckbox("u3")));
    expect(picker().textContent).toContain(t("bot.access.picker.selected", { count: 2 }));

    live.setBot((known) => ({ ...known, access: { kind: "owner_only" } }));
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(accessRadio(live.view, "owner_only").checked).toBe(true);
    expect(saveAccessButton(live.view).disabled).toBe(true);
    expect(live.accesses).toEqual([]);
  });

  it("keeps a dirty named draft but requires a fresh Done before replacing a newer range", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")) });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    pickMembers(live.view, ["u2"]);
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());

    openPicker(live.view);
    flush(() => fireEvent.click(pickerCheckbox("u3")));
    live.setBot((known) => ({ ...known, access: { kind: "everyone" } }));
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(accessRadio(live.view, "named").checked).toBe(true);
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      "Grace",
    );
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).not.toContain(
      "Linus",
    );
    expect(saveAccessButton(live.view).disabled).toBe(true);
    expect(live.accesses).toEqual([]);

    // Reopening shows the kept draft, not the discarded pick. Done is the
    // explicit confirmation that this older selection may replace the new range.
    openPicker(live.view);
    expect(pickerCheckbox("u2").checked).toBe(true);
    expect(pickerCheckbox("u3").checked).toBe(false);
    flush(() => fireEvent.click(pickerButton(t("bot.access.picker.done"))));
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(saveAccessButton(live.view).disabled).toBe(false);
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "named", users: ["u2"] }]));
  });

  it("does not revive a stale named selection by switching scopes", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")) });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    pickMembers(live.view, ["u2"]);
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());

    // Without an external change, crossing scopes still keeps the owner's pick.
    flush(() => fireEvent.click(accessRadio(live.view, "owner_only")));
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      "Grace",
    );
    expect(saveAccessButton(live.view).disabled).toBe(false);

    // The Space moves elsewhere while that named draft is dirty. It now needs
    // a fresh pick, and crossing scopes must not restore the old selection.
    live.setBot((known) => ({ ...known, access: { kind: "everyone" } }));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(true));
    flush(() => fireEvent.click(accessRadio(live.view, "owner_only")));
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      t("bot.access.named.choose"),
    );
    expect(saveAccessButton(live.view).disabled).toBe(true);
    expect(live.accesses).toEqual([]);

    openPicker(live.view);
    flush(() => fireEvent.click(pickerCheckbox("u2")));
    flush(() => fireEvent.click(pickerButton(t("bot.access.picker.done"))));
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(saveAccessButton(live.view).disabled).toBe(false);
  });

  it("does not let same-turn Done bypass reconfirmation after an authoritative change", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    openPicker(live.view);
    flush(() => fireEvent.click(pickerCheckbox("u2")));
    const done = pickerButton(t("bot.access.picker.done"));

    // The read and the old button's event share a flush scope, before the
    // authority effect can close the dialog. The kept draft still cannot save.
    flush(() => {
      live.setBot((known) => ({ ...known, access: { kind: "everyone" } }));
      fireEvent.click(done);
    });

    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    expect(accessRadio(live.view, "named").checked).toBe(true);
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      "Grace",
    );
    expect(saveAccessButton(live.view).disabled).toBe(true);
    expect(live.accesses).toEqual([]);
  });

  it("starts over with the new Bot's range, error, and closed picker", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    pickMembers(live.view, ["u2"]);
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    live.refuseAccess(true);
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-error]")).toBeTruthy(),
    );

    openPicker(live.view);
    expect(document.querySelector(".bot-picker")).toBeTruthy();
    live.setBot((known) => ({
      ...known,
      id: "b2",
      name: "Other",
      access: { kind: "everyone" },
    }));
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    await waitFor(() => expect(accessRadio(live.view, "everyone").checked).toBe(true));
    expect(live.view.container.querySelector("[data-bot-access-error]")).toBeNull();
    expect(live.view.container.querySelector("[data-bot-access-pick]")).toBeNull();
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save"));
    expect(saveAccessButton(live.view).disabled).toBe(true);
  });

  it("saves the Group reply mode at once and rolls it back without clearing the draft", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    pickMembers(live.view, ["u2"]);
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    const group = () =>
      live.view.container.querySelector<HTMLElement>('fieldset[aria-label="Group response mode"]')!;
    const modes = () => [...group().querySelectorAll<HTMLButtonElement>("button")];

    live.refuseResponse(true);
    flush(() => fireEvent.click(modes()[1] as HTMLButtonElement));
    await waitFor(() => expect(live.responses).toEqual(["all"]));
    await waitFor(() => expect(modes()[1]?.getAttribute("aria-pressed")).toBe("false"));
    expect(modes()[0]?.getAttribute("aria-pressed")).toBe("true");
    expect(live.bot().response_mode).toBe("mentions");
    expect(live.view.container.querySelector("[data-bot-access-pick]")?.textContent).toContain(
      "Grace",
    );
    expect(saveAccessButton(live.view).disabled).toBe(false);
    expect(live.accesses).toEqual([]);

    live.refuseResponse(false);
    flush(() => fireEvent.click(modes()[1] as HTMLButtonElement));
    await waitFor(() => expect(live.bot().response_mode).toBe("all"));
    await waitFor(() => expect(modes()[1]?.getAttribute("aria-pressed")).toBe("true"));
    expect(live.accesses).toEqual([]);
    expect(saveAccessButton(live.view).disabled).toBe(false);
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "named", users: ["u2"] }]));
    expect(live.bot().response_mode).toBe("all");
  });

  it("distinguishes the owner's private choice from a reader's owner-only range", () => {
    const home = renderPanel();
    expect(home.container.querySelector("[data-bot-tab='share']")?.textContent).toContain(
      "Only you",
    );
    home.unmount();

    const owner = renderPanel({ initialTab: "share" });
    expect(owner.getByRole("radio", { name: "Only you" })).toBeTruthy();
    expect(owner.queryByRole("radio", { name: "Only the owner" })).toBeNull();
    owner.unmount();

    const reader = renderPanel({
      bot: { ...space.bot, owner: "u2", access: { kind: "owner_only" } },
      initialTab: "share",
    });
    expect(reader.container.textContent).toContain("Only the owner");
    expect(reader.container.textContent).not.toContain("Only you");
    expect(reader.container.querySelector('input[name="bot_access"]')).toBeNull();
  });

  it("uses 仅自己 only for the owner's private choice and 仅所有者 for a reader", () => {
    flush(() => setLocale("zh-CN"));
    const home = renderPanel();
    expect(home.container.querySelector("[data-bot-tab='share']")?.textContent).toContain("仅自己");
    home.unmount();

    const owner = renderPanel({ initialTab: "share" });
    expect(owner.getByRole("radio", { name: "仅自己" })).toBeTruthy();
    expect(owner.queryByRole("radio", { name: "仅所有者" })).toBeNull();
    owner.unmount();

    const reader = renderPanel({
      bot: { ...space.bot, owner: "u2", access: { kind: "owner_only" } },
      initialTab: "share",
    });
    expect(reader.container.textContent).toContain("仅所有者");
    expect(reader.container.textContent).not.toContain("仅自己");
    expect(reader.container.querySelector('input[name="bot_access"]')).toBeNull();
  });

  it("names the owner's current range as 仅自己 when a share save fails", async () => {
    flush(() => setLocale("zh-CN"));
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    pickMembers(live.view, ["u2"]);
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    live.refuseAccess(true);
    flush(() => fireEvent.click(saveAccessButton(live.view)));

    const error = await waitFor(() => botAccessError(live.view));
    expect(error.textContent).toContain("已选成员已保留，当前仍为：仅自己。");
    expect(error.textContent).not.toContain("仅所有者");
  });

  it("shows a shared reader only the range, owner, visible Members, and Group reply mode", () => {
    const view = renderPanel({
      bot: {
        ...space.bot,
        owner: "u2",
        access: { kind: "named", users: ["u1", "u3", "former-member"] },
        owner_memory_count: 3,
        uses_personal_model: true,
        response_mode: "all",
      },
      users: spaceUsers(member("u2", "Grace", "owner"), member("u3", "Linus")),
      initialTab: "share",
    });
    expect(view.container.querySelector("[data-bot-access-members]")?.textContent).toContain(
      t("bot.access.member.you", { name: "Ada" }),
    );
    expect(view.container.querySelector("[data-bot-access-members]")?.textContent).toContain(
      "Linus",
    );
    expect(view.container.querySelector("[data-bot-access-members]")?.textContent).not.toContain(
      "former-member",
    );
    expect(
      [...view.container.querySelectorAll("[data-bot-access-member]")].map((row) =>
        row.getAttribute("data-bot-access-member"),
      ),
    ).toEqual(["u1", "u3"]);
    expect(view.container.textContent).toContain("Grace");
    expect(view.container.textContent).toContain(t("bot.response.all"));
    expect(view.container.querySelector("[data-bot-access-pick]")).toBeNull();
    expect(view.container.querySelector("[data-bot-access-save]")).toBeNull();
    expect(view.container.querySelector('input[name="bot_access"]')).toBeNull();
    expect(view.container.querySelector("[data-shared-memory-note]")).toBeNull();
    expect(view.container.querySelector("[data-personal-model-note]")).toBeNull();
    expect(view.container.querySelector("[data-sharing-risk-note]")).toBeNull();
    expect(view.container.querySelector("fieldset")).toBeNull();
    expect(view.container.querySelector("[data-bot-access-error]")).toBeNull();
  });

  it("names the shared reader when the People list does not include them", () => {
    const view = renderPanel({
      bot: {
        ...space.bot,
        owner: "u2",
        access: { kind: "named", users: ["u1", "u3"] },
      },
      users: [member("u2", "Grace", "owner"), member("u3", "Linus")],
      initialTab: "share",
    });
    const members = view.container.querySelector("[data-bot-access-members]");
    expect(members?.textContent).toContain(t("bot.access.member.you", { name: "Ada" }));
    expect(members?.textContent).toContain("Linus");
    expect(members?.textContent).not.toContain("u1");
  });

  it("blocks a Personal Model share and still lets the owner return to only themselves", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    const personal: Model = {
      ...base,
      id: "personal-1",
      name: "personal-1",
      display_name: "Personal One",
      scope: "personal",
      is_default: false,
    };
    const live = renderLive({
      bot: {
        ...space.bot,
        access: { kind: "named", users: ["u2"] },
        model: personal.id,
        uses_personal_model: true,
      },
      users: spaceUsers(member("u2", "Grace")),
      models: [personal],
    });
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-personal-model-note]")).toBeTruthy(),
    );
    expect(
      [...live.view.container.querySelectorAll<HTMLButtonElement>("button")].some(
        (button) => button.textContent?.trim() === t("bot.share.switchModel"),
      ),
    ).toBe(true);
    expect(saveAccessButton(live.view).disabled).toBe(true);

    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-personal-model-note]")).toBeTruthy(),
    );
    expect(saveAccessButton(live.view).disabled).toBe(true);

    // Returning to only themselves clears the conflict and saves the withdrawal
    // from the earlier named range.
    flush(() => fireEvent.click(accessRadio(live.view, "owner_only")));
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-personal-model-note]")).toBeNull(),
    );
    expect(saveAccessButton(live.view).disabled).toBe(false);
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.bot().access).toEqual({ kind: "owner_only" }));
  });

  it("omits the memory note when the owner keeps no memories", async () => {
    const live = renderLive({
      bot: { ...space.bot, owner_memory_count: 0 },
      users: spaceUsers(member("u2", "Grace")),
    });
    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
    expect(live.view.container.querySelector("[data-shared-memory-note]")).toBeNull();
  });

  it("states the saved scope for every range and lets a new range be saved", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")) });
    const savedStatus = () => live.view.container.querySelector("[data-bot-access-saved]");
    const save = async () => {
      await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
      flush(() => fireEvent.click(saveAccessButton(live.view)));
    };

    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await save();
    await waitFor(() => expect(live.bot().access).toEqual({ kind: "everyone" }));
    await waitFor(() => expect(savedStatus()?.textContent).toBe(t("bot.access.saved.everyone")));
    expect(savedStatus()?.getAttribute("role")).toBe("status");
    expect(live.view.container.querySelector("[data-bot-access-error]")).toBeNull();
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.saved"));
    expect(saveAccessButton(live.view).disabled).toBe(true);
    expect(saveAccessButton(live.view).querySelector(".icon")).toBeTruthy();

    // Changing the draft hides the success, makes the new range saveable, and
    // the next accepted range has its own words.
    flush(() => fireEvent.click(accessRadio(live.view, "owner_only")));
    await waitFor(() => expect(savedStatus()).toBeNull());
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save"));
    await save();
    await waitFor(() => expect(live.bot().access).toEqual({ kind: "owner_only" }));
    await waitFor(() => expect(savedStatus()?.textContent).toBe(t("bot.access.saved.ownerOnly")));
    expect(saveAccessButton(live.view).disabled).toBe(true);

    flush(() => fireEvent.click(accessRadio(live.view, "named")));
    pickMembers(live.view, ["u2"]);
    await waitFor(() => expect(document.querySelector(".bot-picker")).toBeNull());
    await save();
    await waitFor(() => expect(live.bot().access).toEqual({ kind: "named", users: ["u2"] }));
    await waitFor(() =>
      expect(savedStatus()?.textContent).toBe(t("bot.access.saved.named", { names: "Grace" })),
    );
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.saved"));
    expect(saveAccessButton(live.view).disabled).toBe(true);
  });

  it("shows the saved range when the write lands before the page read catches up", async () => {
    const live = renderLive({
      users: spaceUsers(member("u2", "Grace")),
      syncAccess: false,
    });
    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "everyone" }]));

    // The accepted write is the save result; the Bot the panel holds has not
    // been read back yet.
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-saved]")?.textContent).toBe(
        t("bot.access.saved.everyone"),
      ),
    );
    expect(live.bot().access).toEqual({ kind: "owner_only" });
    expect(live.view.container.querySelector("[data-bot-access-error]")).toBeNull();
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.saved"));
    expect(saveAccessButton(live.view).disabled).toBe(true);

    // The read that follows (an event refresh here) lands with the accepted
    // range: the draft stays and the status is still right.
    live.setBot((known) => ({ ...known, access: { kind: "everyone" } }));
    await waitFor(() => {
      expect(live.view.container.querySelector("[data-bot-access-error]")).toBeNull();
      expect(live.view.container.querySelector("[data-bot-access-saved]")?.textContent).toBe(
        t("bot.access.saved.everyone"),
      );
      expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.saved"));
      expect(saveAccessButton(live.view).disabled).toBe(true);
    });
  });

  it("does not claim Saved when a fresh old-range read arrives while the write is pending", async () => {
    const live = renderLive({
      users: spaceUsers(member("u2", "Grace")),
      holdAccess: 1,
      syncAccess: false,
    });
    const botAtStart = live.bot();
    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "everyone" }]));

    // A real page answer is a new Bot object even though its range is still the
    // old one. It must win over the accepted write's unconfirmed Saved note.
    live.setBot((known) => ({ ...known, name: "Fresh name" }));
    flush();
    expect(live.bot()).not.toBe(botAtStart);
    live.releaseAccess();

    await waitFor(() => expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save")));
    expect(live.view.container.querySelector("[data-bot-access-saved]")).toBeNull();
    expect(live.view.container.querySelector("[data-bot-access-error]")).toBeNull();
    expect(live.bot().access).toEqual({ kind: "owner_only" });
    expect(saveAccessButton(live.view).disabled).toBe(false);
  });

  it("still confirms Saved when a fresh read returns the accepted range while the write is pending", async () => {
    const live = renderLive({
      users: spaceUsers(member("u2", "Grace")),
      holdAccess: 1,
      syncAccess: false,
    });
    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "everyone" }]));

    live.setBot((known) => ({ ...known, access: { kind: "everyone" } }));
    await waitFor(() => expect(live.bot().access).toEqual({ kind: "everyone" }));
    live.releaseAccess();

    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-saved]")?.textContent).toBe(
        t("bot.access.saved.everyone"),
      ),
    );
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.saved"));
    expect(saveAccessButton(live.view).disabled).toBe(true);
  });

  it("does not claim a saved range the Space moved to while the save was on its way", async () => {
    const live = renderLive({
      users: spaceUsers(member("u2", "Grace")),
      holdAccess: 1,
      syncAccess: false,
    });
    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "everyone" }]));

    // Another client moves the Space to a named range before the save's write
    // is acknowledged, and the page read lands while the save is pending.
    live.setBot((known) => ({ ...known, access: { kind: "named", users: ["u2"] } }));
    await waitFor(() => expect(accessRadio(live.view, "everyone").checked).toBe(true));
    live.releaseAccess();

    await waitFor(() => expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save")));
    expect(live.view.container.querySelector("[data-bot-access-saved]")).toBeNull();
    expect(live.view.container.querySelector("[data-bot-access-error]")).toBeNull();
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));

    // The accepted range can be saved again over the range the Space holds.
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() =>
      expect(live.accesses).toEqual([{ kind: "everyone" }, { kind: "everyone" }]),
    );
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-saved]")?.textContent).toBe(
        t("bot.access.saved.everyone"),
      ),
    );
  });

  it("clears a saved range when a fresh read shows the Space kept the old one", async () => {
    const live = renderLive({
      users: spaceUsers(member("u2", "Grace")),
      syncAccess: false,
    });
    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "everyone" }]));
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-saved]")?.textContent).toBe(
        t("bot.access.saved.everyone"),
      ),
    );
    expect(live.bot().access).toEqual({ kind: "owner_only" });

    // The write's own read failed; a fresh page read then reports the range
    // the Space held before the save.
    live.setBot((known) => ({ ...known, name: "Fresh name" }));
    await waitFor(() => expect(accessRadio(live.view, "owner_only").checked).toBe(true));
    expect(live.view.container.querySelector("[data-bot-access-saved]")).toBeNull();
    expect(live.view.container.querySelector("[data-bot-access-error]")).toBeNull();
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save"));
    expect(saveAccessButton(live.view).disabled).toBe(true);

    // The saved range is a fresh change again, not a stale "Saved".
    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
    expect(live.view.container.querySelector("[data-bot-access-saved]")).toBeNull();
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() =>
      expect(live.accesses).toEqual([{ kind: "everyone" }, { kind: "everyone" }]),
    );
  });

  it("drops a saved range when the Space moves elsewhere and lets it be saved again", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.bot().access).toEqual({ kind: "everyone" }));
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-saved]")).toBeTruthy(),
    );

    // Another client takes the share away: the clean draft follows the Space
    // and the old success is no longer news.
    live.setBot((known) => ({ ...known, access: { kind: "owner_only" } }));
    await waitFor(() => expect(accessRadio(live.view, "owner_only").checked).toBe(true));
    expect(live.view.container.querySelector("[data-bot-access-saved]")).toBeNull();
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save"));
    expect(saveAccessButton(live.view).disabled).toBe(true);

    // Picking the previously saved range is a new change, not a stale "Saved".
    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
    expect(live.view.container.querySelector("[data-bot-access-saved]")).toBeNull();
    expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save"));
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() =>
      expect(live.accesses).toEqual([{ kind: "everyone" }, { kind: "everyone" }]),
    );
  });

  it("drops the saved status when another Bot opens", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    flush(() => fireEvent.click(accessRadio(live.view, "everyone")));
    await waitFor(() => expect(saveAccessButton(live.view).disabled).toBe(false));
    flush(() => fireEvent.click(saveAccessButton(live.view)));
    await waitFor(() => expect(live.bot().access).toEqual({ kind: "everyone" }));
    await waitFor(() =>
      expect(live.view.container.querySelector("[data-bot-access-saved]")).toBeTruthy(),
    );

    live.setBot((known) => ({
      ...known,
      id: "b2",
      name: "Other",
      access: { kind: "everyone" },
    }));
    await waitFor(() => expect(saveAccessButton(live.view).textContent).toBe(t("bot.access.save")));
    expect(live.view.container.querySelector("[data-bot-access-saved]")).toBeNull();
    expect(saveAccessButton(live.view).disabled).toBe(true);
  });
});

describe("the Bot's reading voice", () => {
  function voiceSelect(view: { container: HTMLElement }): HTMLSelectElement {
    const element = view.container.querySelector<HTMLSelectElement>('select[name="bot_voice"]');
    if (!element) throw new Error("no reading voice select");
    return element;
  }

  it("offers the default voice and the shared voices, saved on this device", () => {
    const view = renderPanel();
    const row = view.container.querySelector<HTMLElement>('[data-bot-row="voice"]');
    expect(row?.textContent).toContain("Reading voice");
    expect(view.container.textContent).toContain(
      "Used when this Bot's replies are read aloud on this device.",
    );
    const select = voiceSelect(view);
    expect(select.value).toBe("");
    expect(Array.from(select.options).map((option) => option.value)).toEqual([
      "",
      ...SPEECH_VOICES,
      "__custom__",
    ]);
    expect(Array.from(select.options).map((option) => option.textContent)).toEqual([
      "Default voice",
      ...SPEECH_VOICES,
      "Custom voice…",
    ]);

    flush(() => fireEvent.change(select, { target: { value: "nova" } }));
    expect(botVoiceChoice(space.bot.id)).toBe("nova");
    expect(JSON.parse(localStorage.getItem("neha.voice.speech.botVoice") ?? "null")).toEqual({
      [space.bot.id]: "nova",
    });

    flush(() => fireEvent.change(select, { target: { value: "" } }));
    expect(botVoiceChoice(space.bot.id)).toBeNull();
    expect(localStorage.getItem("neha.voice.speech.botVoice")).toBeNull();
  });

  it("keeps a saved Provider voice and lets the owner enter a custom id", () => {
    setBotVoiceChoice(space.bot.id, "sage");
    const saved = renderPanel();
    expect(voiceSelect(saved).value).toBe("sage");
    saved.unmount();

    setBotVoiceChoice(space.bot.id, "legacy-voice");
    const stale = renderPanel();
    expect(voiceSelect(stale).value).toBe("legacy-voice");
    expect(Array.from(voiceSelect(stale).options).map((option) => option.value)).toContain(
      "legacy-voice",
    );
    flush(() => fireEvent.change(voiceSelect(stale), { target: { value: "__custom__" } }));
    const input = stale.container.querySelector<HTMLInputElement>('input[name="bot_voice_custom"]');
    expect(input).not.toBeNull();
    expect(input?.value).toBe("legacy-voice");
    flush(() => fireEvent.input(input as HTMLInputElement, { target: { value: "longxiaochun" } }));
    expect(botVoiceChoice(space.bot.id)).toBe("longxiaochun");
    expect(voiceSelect(stale).value).toBe("__custom__");
    stale.unmount();

    const reopened = renderPanel();
    expect(voiceSelect(reopened).value).toBe("longxiaochun");
    reopened.unmount();
  });

  it("shows the voice read-only to another User", () => {
    setBotVoiceChoice(space.bot.id, "echo");
    const view = renderPanel({ bot: { ...space.bot, owner: "u2" } });
    expect(view.container.querySelector('select[name="bot_voice"]')).toBeNull();
    expect(view.container.querySelector('[data-bot-row="voice"]')?.textContent).toContain("echo");
    view.unmount();

    setBotVoiceChoice(space.bot.id, null);
    const defaults = renderPanel({ bot: { ...space.bot, owner: "u2" } });
    expect(defaults.container.querySelector('[data-bot-row="voice"]')?.textContent).toContain(
      "Default voice",
    );
  });
});
