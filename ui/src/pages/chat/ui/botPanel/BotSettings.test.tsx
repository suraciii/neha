import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  AccountCreditSummary,
  Bot,
  BotAccess,
  BotTemplateStatusResult,
  ChannelSummary,
  Commands,
  Computer,
  InstalledPlugin,
  McpServer,
  MemoryList,
  Model,
  Provider,
  ResponseMode,
  Skill,
  User,
  VoiceConfig,
  VoiceModelOption,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import {
  botVoiceChoice,
  SPEECH_VOICES,
  setBotVoiceChoice,
  setSpeechVoiceChoice,
} from "@/shared/dictation";
import { api } from "@/shared/http";
import { setLocale, t } from "@/shared/i18n";
import type { WriteOutcome } from "@/shared/lib/errors";
import { dateTimeLabel } from "@/shared/lib/format";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { CARTESIA_DEFAULT_VOICE, CARTESIA_VOICES, setVoiceConfigSnapshot } from "@/shared/voice";
import { FakeCommands, space } from "@/test/fakeSpace";
import { emptyAutomations } from "../../model/automation";
import BotPanel from "../BotPanel";

const memories = (): MemoryList => ({ entries: [], used: {}, limits: {} });

interface Options {
  bot?: Bot;
  busy?: boolean;
  getBusy?: () => boolean;
  intent?: { bot: string; kind: "identity" | "picture" | "instructions" } | null;
  onIntentHandled?: () => void;
  onDescription?: (text: string) => Promise<boolean>;
  notificationMuted?: () => boolean;
  onNotificationMute?: (muted: boolean) => Promise<boolean>;
  getBot?: () => Bot;
  getUsers?: () => User[];
  users?: User[];
  initialTab?: "info" | "computer" | "share";
  soloLocal?: boolean;
  getSoloLocal?: () => boolean;
  mobile?: boolean;
  memories?: MemoryList;
  models?: Model[];
  providers?: Provider[];
  deploymentCredit?: AccountCreditSummary | null;
  allowPersonalProviders?: boolean;
  computer?: Computer | null;
  computers?: Computer[];
  onRename?: (name: string) => Promise<boolean>;
  onInstructions?: (text: string) => Promise<boolean>;
  onModel?: (model: string | null, thinking: string | null) => Promise<boolean>;
  onRequestDelete?: () => void;
  onAccess?: (access: BotAccess) => WriteOutcome | Promise<WriteOutcome>;
  onOpenComputerSettings?: (computer: string) => void;
  onResponseMode?: (mode: ResponseMode) => Promise<boolean>;
  onShareAsTemplate?: (bot: Bot) => void;
  publicPagesEnabled?: boolean;
  tempChatEnabled?: boolean;
  templateLink?: BotTemplateStatusResult | null | (() => BotTemplateStatusResult | null);
  onTemplateLinkChanged?: (bot: string) => Promise<void> | void;
  automationSupported?: boolean;
  channelsEnabled?: boolean;
  onOpenChannels?: () => void;
  packages?: InstalledPlugin[];
  mcps?: McpServer[];
  skills?: Skill[];
  computeSupported?: boolean;
  onToggleTools?: (serverIds: string[], skillIds: string[], enabled: boolean) => Promise<boolean>;
  onSetBotMcpCredential?: (server: string, credential: string) => Promise<boolean>;
  onClearBotMcpCredential?: (server: string) => Promise<boolean>;
  voiceConfig?: VoiceConfig | null;
  voiceSpeech?: boolean;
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

function channel(overrides: Partial<ChannelSummary> = {}): ChannelSummary {
  return {
    kind: "weixin",
    connected: true,
    status: "active",
    sync_mode: "smart",
    target_bot_id: space.bot.id,
    target_bot_name: space.bot.name,
    target_follows_primary: false,
    proactive_window_active: true,
    last_inbound_at: null,
    last_error: null,
    ...overrides,
  };
}

function renderPanel(options: Options = {}) {
  const commands = new FakeCommands() as unknown as Commands & {
    supportsVoiceSpeech?: () => boolean;
  };
  if (options.voiceSpeech === true) commands.supportsVoiceSpeech = () => true;
  const answer = vi.fn(async () => true);
  const accessAnswer = vi.fn(async (): Promise<WriteOutcome> => ({ ok: true }));
  const standing = emptyAutomations();
  standing.supported = options.automationSupported ?? true;
  const bot = () => (options.getBot ? options.getBot() : (options.bot ?? space.bot));
  const users = () => (options.getUsers ? options.getUsers() : (options.users ?? []));
  const sourceLink = options.templateLink;
  const templateLink = typeof sourceLink === "function" ? sourceLink : () => sourceLink ?? null;
  return render(() => (
    <BotPanel
      bot={{
        bot: () => bot(),
        computer: () => options.computer ?? null,
        computers: () => options.computers ?? [],
        rules: () => [],
        memories: () => options.memories ?? memories(),
        users: () => users(),
        skills: () => options.skills ?? [],
        mcps: () => options.mcps ?? [],
        packages: () => options.packages,
        computeSupported: () => options.computeSupported,
        standing: () => standing,
        status: () => "idle",
        activity: () => null,
        busy: () => (options.getBusy ? options.getBusy() : (options.busy ?? false)),
        error: () => null,
        voiceConfig: () => options.voiceConfig,
        groupIds: () => [],
        inGroup: () => undefined,
        vaultEvents: () => undefined,
      }}
      workspace={{
        account: () => space.account,
        soloLocal: () => (options.getSoloLocal ? options.getSoloLocal() : options.soloLocal),
        mobile: () => options.mobile,
        boards: () => [],
        commands,
        models: () => options.models ?? [],
        providers: () => options.providers ?? [],
        deploymentCredit: () => options.deploymentCredit,
        billingUrl: () => undefined,
        allowPersonalProviders: () => options.allowPersonalProviders,
        vendors: () => undefined,
        publicPagesEnabled: () => options.publicPagesEnabled,
        tempChatEnabled: () => options.tempChatEnabled,
        templateLink: () => templateLink(),
        channelsEnabled: () => options.channelsEnabled,
        settingsOpen: () => undefined,
      }}
      actions={{
        renameBot: options.onRename ?? answer,
        saveBotDescription: options.onDescription ?? answer,
        saveBotInstructions: options.onInstructions ?? answer,
        saveBotPicture: answer,
        updateBotAccess: (access) => (options.onAccess ? options.onAccess(access) : accessAnswer()),
        setResponseMode: options.onResponseMode ?? answer,
        setBotTools: options.onToggleTools,
        setBotMcpCredential: options.onSetBotMcpCredential,
        clearBotMcpCredential: options.onClearBotMcpCredential,
        saveBotModel: options.onModel ?? answer,
        grantFolder: () => {},
        dropGrant: () => {},
        grantReadFolder: () => {},
        dropReadGrant: () => {},
        setFullAccess: () => {},
        moveBotTo: () => {},
        resetWorkspace: () => {},
        removeRules: () => {},
        saveMemory: answer,
        removeMemory: () => {},
        loadAutomations: () => {},
      }}
      nav={{
        initialTab: () => options.initialTab,
        intent: () => options.intent ?? null,
        onIntentHandled: options.onIntentHandled ?? (() => {}),
        onClose: () => {},
        managePlugins: () => {},
        requestDelete: () => options.onRequestDelete?.(),
        shareAsTemplate: options.onShareAsTemplate,
        templateLinkChanged: options.onTemplateLinkChanged,
        openChannels: options.onOpenChannels,
        openComputerSettings: options.onOpenComputerSettings,
      }}
      notifications={{
        muted: () => (options.notificationMuted ? options.notificationMuted() : false),
        busy: () => false,
        change: async (_scope, muted) =>
          options.onNotificationMute ? options.onNotificationMute(muted) : answer(),
      }}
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

// The identity editor folds behind the name's pencil; the instructions behind
// their own row. A test that reads or types in either opens it first, the way
// the owner does, then reads the field.
function openIdentity(view: { container: HTMLElement }): void {
  const toggle = view.container.querySelector<HTMLButtonElement>("[data-bot-identity-edit]");
  if (!toggle) throw new Error("no identity pencil");
  if (toggle.getAttribute("aria-expanded") === "true") return;
  flush(() => fireEvent.click(toggle));
}

function openInstructions(view: { container: HTMLElement }): void {
  const row = view.container.querySelector<HTMLButtonElement>("[data-bot-instructions]");
  if (!row) throw new Error("no instructions row");
  if (row.getAttribute("aria-expanded") === "true") return;
  flush(() => fireEvent.click(row));
}

function type(view: { container: HTMLElement }, name: string, value: string): void {
  if (name === "bot_name" || name === "bot_description") openIdentity(view);
  if (name === "bot_instructions") openInstructions(view);
  flush(() => fireEvent.input(field(view, name), { target: { value } }));
}

function leave(view: { container: HTMLElement }, name: string): void {
  if (name === "bot_name" || name === "bot_description") openIdentity(view);
  if (name === "bot_instructions") openInstructions(view);
  flush(() => fireEvent.blur(field(view, name)));
}

type View = { container: HTMLElement };

function member(id: string, display_name: string, role: User["role"] = "member"): User {
  return { id, display_name, role, authenticator: false };
}

function spaceUsers(...rest: User[]): User[] {
  return [member("u1", "Ada", "owner"), ...rest];
}

function shareButton(view: View): HTMLButtonElement {
  const button = view.container.querySelector<HTMLButtonElement>("[data-bot-share]");
  if (!button) throw new Error("no Share button");
  return button;
}

function openShare(view: View): void {
  flush(() => fireEvent.click(shareButton(view)));
}

function shareSheet(): HTMLElement {
  const dialog = document.querySelector<HTMLElement>("[data-bot-share-sheet]");
  if (!dialog) throw new Error("no Share sheet");
  return dialog;
}

function shareSaveButton(): HTMLButtonElement {
  const button = shareSheet().querySelector<HTMLButtonElement>("[data-bot-share-save]");
  if (!button) throw new Error("no Share save button");
  return button;
}

function shareAvatar(id: string): HTMLButtonElement {
  const button = shareSheet().querySelector<HTMLButtonElement>(`[data-bot-share-avatar="${id}"]`);
  if (!button) throw new Error(`no Share face ${id}`);
  return button;
}

// A refusal beside a control on the panel itself, such as the Primary Bot's
// one-press withdrawal.
function botAccessError(view: View): HTMLElement {
  const error = view.container.querySelector<HTMLElement>("[data-bot-access-error]");
  if (!error) throw new Error("no inline access error");
  return error;
}

// A refused save inside the Share sheet, which renders in a portal.
function shareError(): HTMLElement {
  const error = shareSheet().querySelector<HTMLElement>("[data-bot-access-error]");
  if (!error) throw new Error("no Share refusal");
  return error;
}

function faceOrder(): string[] {
  return [...shareSheet().querySelectorAll("[data-bot-share-avatar]")].map(
    (element) => element.getAttribute("data-bot-share-avatar") ?? "",
  );
}

function openDirectory(): void {
  const find = shareSheet().querySelector<HTMLButtonElement>("[data-bot-share-find]");
  if (!find) throw new Error("no Find control");
  flush(() => fireEvent.click(find));
}

function directory(): HTMLElement {
  const element = shareSheet().querySelector<HTMLElement>("[data-bot-share-directory]");
  if (!element) throw new Error("no member directory");
  return element;
}

function directoryRow(name: string): HTMLInputElement {
  const input = directory().querySelector<HTMLInputElement>(`input[name="${name}"]`);
  if (!input) throw new Error(`no directory row ${name}`);
  return input;
}

function shareMode(value: "use" | "copy"): HTMLButtonElement {
  const button = shareSheet().querySelector<HTMLButtonElement>(
    `[data-bot-share-tabs] [data-value="${value}"]`,
  );
  if (!button) throw new Error(`no Share segment ${value}`);
  return button;
}

function alertDialog(): HTMLElement {
  const dialog = document.querySelector<HTMLElement>('[role="alertdialog"]');
  if (!dialog) throw new Error("no confirmation dialog");
  return dialog;
}

function dialogButton(dialog: HTMLElement, label: string): HTMLButtonElement {
  const button = [...dialog.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => known.textContent?.trim() === label,
  );
  if (!button) throw new Error(`no dialog button ${label}`);
  return button;
}

function ownComputer(): Computer {
  return {
    id: "p1",
    owner: "u1",
    kind: "local",
    online: true,
    working_dir: "/work",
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
  };
}

beforeAll(() => {
  setLocale("en-US");
});

beforeEach(() => {
  setVoiceConfigSnapshot(null);
  setLocale("en-US");
  space.reset();
  space.holds = {};
  space.refuse = {};
  localStorage.clear();
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  forgetShortcutLayers();
  history.replaceState(null, "", "/");
});

describe("the Bot settings home", () => {
  it("opens on the identity, instructions, and preference rows", async () => {
    space.bot.instructions = "Keep answers brief.";
    const view = renderPanel();

    expect(panel(view).getAttribute("data-bot-section")).toBe("info");
    expect(view.container.querySelector(".page__titles h1")?.textContent).toBe("Bot settings");
    // The identity and the instructions read as words until the owner asks to
    // change them; the pencil and the row are how the owner asks.
    expect(view.container.textContent).toContain("Scout");
    expect(view.container.querySelector("[data-bot-identity-edit]")).toBeTruthy();
    expect(view.container.querySelector("[data-bot-instructions]")).toBeTruthy();
    expect(view.container.querySelector('[name="bot_name"]')).toBeNull();
    openIdentity(view);
    expect(field(view, "bot_name").value).toBe("Scout");
    openInstructions(view);
    expect((field(view, "bot_instructions") as HTMLTextAreaElement).value).toBe(
      "Keep answers brief.",
    );
    expect(view.container.textContent).toContain("Memory");
    expect(view.container.textContent).toContain("Model");
    expect(view.container.textContent).toContain(
      t("bot.settings.notifications", { name: "Scout" }),
    );
    expect(shareButton(view)).toBeTruthy();
    expect(view.container.querySelector('[data-bot-tab="share"]')).toBeNull();
    expect(view.container.querySelector("[data-bot-share-template]")).toBeNull();
    expect(view.container.querySelector('[data-bot-row="response"]')).toBeTruthy();
    expect(view.container.querySelector('[data-bot-tab="automations"]')).toBeTruthy();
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

  describe("message channel discovery", () => {
    it("keeps the Primary Bot's channel row before a connection exists and opens Settings", async () => {
      const read = vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
      const open = vi.fn();
      const view = renderPanel({
        bot: { ...space.bot, primary: true },
        channelsEnabled: true,
        onOpenChannels: open,
      });

      const row = view.container.querySelector<HTMLButtonElement>('[data-bot-row="channels"]');
      expect(row?.textContent).toContain("Channels");
      expect(row?.textContent).toContain(t("bot.settings.channels.connect"));
      await waitFor(() => expect(read).toHaveBeenCalledOnce());
      if (!row) throw new Error("no Primary Bot channel row");
      flush(() => fireEvent.click(row));
      expect(open).toHaveBeenCalledOnce();
    });

    it("names every connected channel instead of assuming WeChat", async () => {
      vi.spyOn(api, "channels").mockResolvedValue({
        enabled: true,
        channels: [channel({ kind: "telegram", target_bot_name: space.bot.name }), channel()],
      });
      const view = renderPanel({
        bot: { ...space.bot, primary: true },
        channelsEnabled: true,
        onOpenChannels: vi.fn(),
      });

      await waitFor(() =>
        expect(view.container.querySelector('[data-bot-row="channels"]')?.textContent).toContain(
          "Connected to WeChat · Telegram",
        ),
      );
    });

    it.each([
      ["reauth_required", "settings.channels.state.reauth"],
      ["paused", "settings.channels.state.paused"],
    ] as const)("surfaces a channel's %s state", async (status, key) => {
      const label = t(key);
      vi.spyOn(api, "channels").mockResolvedValue({
        enabled: true,
        channels: [channel({ status })],
      });
      const view = renderPanel({
        bot: { ...space.bot, primary: true },
        channelsEnabled: true,
        onOpenChannels: vi.fn(),
      });

      await waitFor(() =>
        expect(view.container.querySelector('[data-bot-row="channels"]')?.textContent).toContain(
          `${label} · WeChat`,
        ),
      );
    });

    it("surfaces an active channel with a recorded error as temporarily interrupted", async () => {
      vi.spyOn(api, "channels").mockResolvedValue({
        enabled: true,
        channels: [channel({ status: "active", last_error: "upstream_unreachable" })],
      });
      const view = renderPanel({
        bot: { ...space.bot, primary: true },
        channelsEnabled: true,
        onOpenChannels: vi.fn(),
      });

      await waitFor(() =>
        expect(view.container.querySelector('[data-bot-row="channels"]')?.textContent).toContain(
          `${t("settings.channels.state.paused")} · WeChat`,
        ),
      );
    });

    it("keeps an ordinary Bot quiet until a channel points to it", async () => {
      const read = vi.spyOn(api, "channels").mockResolvedValue({ enabled: true, channels: [] });
      const quiet = renderPanel({
        bot: { ...space.bot, primary: false },
        channelsEnabled: true,
        onOpenChannels: vi.fn(),
      });
      await waitFor(() => expect(read).toHaveBeenCalledOnce());
      expect(quiet.container.querySelector('[data-bot-row="channels"]')).toBeNull();
      quiet.unmount();

      read.mockResolvedValue({ enabled: true, channels: [channel()] });
      const connected = renderPanel({
        bot: { ...space.bot, primary: false },
        channelsEnabled: true,
        onOpenChannels: vi.fn(),
      });
      await waitFor(() =>
        expect(
          connected.container.querySelector('[data-bot-row="channels"]')?.textContent,
        ).toContain("Connected to WeChat"),
      );
    });

    it("hides the row and skips the channel read when both channel flags are off", () => {
      const read = vi.spyOn(api, "channels");
      const view = renderPanel({
        bot: { ...space.bot, primary: true },
        channelsEnabled: false,
        onOpenChannels: vi.fn(),
      });

      expect(view.container.querySelector('[data-bot-row="channels"]')).toBeNull();
      expect(read).not.toHaveBeenCalled();
    });

    it("renders no dead channel row without a Settings route", () => {
      const read = vi.spyOn(api, "channels");
      const view = renderPanel({
        bot: { ...space.bot, primary: true },
        channelsEnabled: true,
      });

      expect(view.container.querySelector('[data-bot-row="channels"]')).toBeNull();
      expect(read).not.toHaveBeenCalled();
    });
  });

  it("keeps Advanced folded after returning from Usage & runs or Automations", async () => {
    const view = renderPanel();
    expect(view.container.querySelector("[data-bot-advanced-panel]")).toBeNull();

    for (const tab of ["activity", "automations"] as const) {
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

    // The Primary note reads directly under the identity row, before the
    // settings cards, so it explains the Bot it belongs to.
    const who = view.container.querySelector<HTMLElement>(".bot-settings__who");
    const note = view.container.querySelector<HTMLElement>("[data-bot-primary-note]");
    expect(note?.textContent).toBe(t("bot.primary.note"));
    if (!who || !note) throw new Error("no identity row or Primary note");
    expect(who.compareDocumentPosition(note) & Node.DOCUMENT_POSITION_FOLLOWING).toBe(
      Node.DOCUMENT_POSITION_FOLLOWING,
    );
    // A Primary Bot carries the identity row without the Share entry.
    expect(who?.querySelector("[data-bot-share]")).toBeNull();
    expect(who?.querySelector("[data-bot-identity-edit]")).toBeTruthy();

    // An ordinary Bot carries the picture, the name with its pencil, and the
    // Share entry at the end of the same row; no field is on screen until the
    // pencil opens one.
    const ordinary = renderPanel();
    const row = ordinary.container.querySelector<HTMLElement>(".bot-settings__who");
    expect(row?.querySelector("[data-bot-identity-edit]")).toBeTruthy();
    expect(row?.querySelector("[data-bot-share]")).toBeTruthy();
    ordinary.unmount();
    openIdentity(view);
    expect(
      [...view.container.querySelectorAll(".bot-settings__identity-fields .field__label")].map(
        (label) => label.textContent,
      ),
    ).toEqual([t("bot.section.name"), t("bot.settings.description")]);

    // The voice row names the device preference and adds no small note; the
    // choice itself is the only control.
    const voiceRow = view.container.querySelector<HTMLElement>('[data-bot-row="voice"]');
    expect(voiceRow?.textContent).toContain(t("bot.settings.voice"));
    expect(voiceRow?.querySelector("[data-bot-voice-note]")).toBeNull();
    expect(voiceRow?.querySelector("select")).toBeTruthy();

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
    const view = renderPanel({
      mobile: true,
      initialTab: "share",
      models: [personal],
      users: spaceUsers(member("u2", "Grace")),
    });
    expect(document.querySelector("[data-bot-share-sheet]")).toBeTruthy();
    flush(() => fireEvent.click(shareAvatar("u2")));
    await waitFor(() =>
      expect(shareSheet().textContent).toContain(t("bot.access.personalModelWarning")),
    );
    expect(shareSaveButton().disabled).toBe(true);

    const close = shareSheet().querySelector<HTMLButtonElement>(".dialog__close");
    if (!close) throw new Error("no Share close control");
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
    expect(panel(view).getAttribute("data-bot-section")).toBe("info");
    const trigger = view.container.querySelector<HTMLButtonElement>(".bot-model__trigger");
    if (!trigger) throw new Error("no Model trigger");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".bot-model__picker")).toBeTruthy());
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    expect(picker?.textContent).toContain("Personal One");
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
    const view = renderPanel({ models: [personal], users: spaceUsers(member("u2", "Grace")) });

    // A private Bot stays quiet.
    openShare(view);
    expect(document.querySelector("[data-shared-memory-note]")).toBeNull();
    expect(document.querySelector("[data-personal-model-note]")).toBeNull();

    flush(() => fireEvent.click(shareAvatar("u2")));
    await waitFor(() =>
      expect(document.querySelector("[data-shared-memory-note]")?.textContent).toContain(
        t("bot.share.sharedMemory", { count: 2 }),
      ),
    );
    expect(document.querySelector("[data-personal-model-note]")?.textContent).toContain(
      t("bot.share.switchModel"),
    );

    // The Model switch closes the sheet and takes the owner to the home where
    // the Model lives.
    const switchModel = [...shareSheet().querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === t("bot.share.switchModel"),
    );
    if (!switchModel) throw new Error("no switch-model control");
    flush(() => fireEvent.click(switchModel));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
    expect(panel(view).getAttribute("data-bot-section")).toBe("info");
    expect(view.container.querySelector(".bot-model__trigger")).toBeTruthy();

    // The memory action opens the Memory page and closes the sheet.
    openShare(view);
    flush(() => fireEvent.click(shareAvatar("u2")));
    const memoryAction = shareSheet().querySelector<HTMLButtonElement>(
      "button[data-shared-memory-note]",
    );
    if (!memoryAction) throw new Error("no memory action control");
    flush(() => fireEvent.click(memoryAction));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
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

    openInstructions(view);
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

    openInstructions(view);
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
    expect(view.container.querySelector("[data-bot-identity-edit]")).toBeNull();
    // The instructions row opens the same words for a reader, without an editor.
    openInstructions(view);
    expect(view.container.textContent).toContain("No instructions.");
    expect(view.container.querySelector('[name="bot_instructions"]')).toBeNull();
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

  it("offers one Share entry at the end of the identity row and no duplicate template row", async () => {
    const onShareAsTemplate = vi.fn();
    const view = renderPanel({
      onShareAsTemplate,
      users: spaceUsers(member("u2", "Grace")),
    });
    const share = shareButton(view);
    expect(share.getAttribute("aria-label")).toBe(
      t("bot.share.action.aria", { name: space.bot.name }),
    );
    expect(share.closest(".bot-settings__who")).toBeTruthy();
    expect(view.container.querySelector("[data-bot-share-template]")).toBeNull();
    expect(view.container.querySelector('[data-bot-tab="share"]')).toBeNull();
    openShare(view);
    expect(shareSheet().textContent).toContain(t("bot.share.title", { name: space.bot.name }));
    expect(shareSheet().querySelector("[data-bot-share-tabs]")).toBeTruthy();
    expect(shareSheet().querySelector('[data-bot-share-pane="use"]')).toBeTruthy();
    expect(onShareAsTemplate).not.toHaveBeenCalled();

    // The more menu keeps the owner actions without a second share entry.
    const trigger = view.container.querySelector<HTMLButtonElement>("[data-bot-more] button");
    if (!trigger) throw new Error("no more menu");
    flush(() => fireEvent.click(trigger));
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll('[role="menuitem"]').length).toBeGreaterThan(0),
    );
    const labels = [...view.baseElement.querySelectorAll('[role="menuitem"]')].map((item) =>
      item.textContent?.trim(),
    );
    expect(labels).not.toContain("Share as template");
    expect(labels).toContain("Delete Bot");
  });

  it("hides the Share entry for the Primary Bot and for a reader who is not the owner", () => {
    const onShareAsTemplate = vi.fn();
    const primary = renderPanel({
      bot: { ...space.bot, primary: true },
      onShareAsTemplate,
    });
    expect(primary.container.querySelector("[data-bot-share]")).toBeNull();
    expect(primary.container.querySelector("[data-bot-share-template]")).toBeNull();
    cleanup();

    const shared = renderPanel({
      bot: { ...space.bot, owner: "u2" },
      onShareAsTemplate,
    });
    expect(shared.container.querySelector("[data-bot-share]")).toBeNull();
    expect(shared.container.querySelector("[data-bot-share-template]")).toBeNull();
    // The reader keeps the read-only access summary instead of a Share sheet.
    expect(shared.container.querySelector('[data-bot-tab="share"]')).toBeTruthy();
    expect(shared.container.querySelector("[data-bot-more]")).toBeNull();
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
    // The Share sheet stays the entry for preparing a copy and curating a new
    // draft; the link section updates the same link through that flow.
    expect(view.container.querySelector("[data-bot-share]")).toBeTruthy();

    const update = [...section.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent === "Update template",
    );
    if (!update) throw new Error("no Update template action");
    flush(() => fireEvent.click(update));
    expect(onShareAsTemplate).toHaveBeenCalledWith(space.bot);
  });

  it("revokes the public template link after a two-step confirmation", async () => {
    const [link, setLink] = createSignal<BotTemplateStatusResult | null>(activeTemplateLink());
    const onShareAsTemplate = vi.fn();
    const onTemplateLinkChanged = vi.fn(async () => {
      setLink(revokedTemplateLink());
    });
    const view = renderPanel({
      publicPagesEnabled: true,
      templateLink: () => link(),
      onShareAsTemplate,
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
      "This link no longer works. Prepare a new copy to publish a fresh link.",
    );
    // The revoked card offers a direct way to prepare a new copy.
    const prepareNew = [...(section()?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
      (button) => button.textContent === "Prepare new copy",
    );
    expect(prepareNew).toBeTruthy();
    flush(() => fireEvent.click(prepareNew!));
    expect(onShareAsTemplate).toHaveBeenCalledWith(space.bot);
    // The Share sheet remains the way to publish again.
    expect(view.container.querySelector("[data-bot-share]")).toBeTruthy();
  });

  it("keeps keyboard focus inside the panel after revoking removes its trigger", async () => {
    const [link, setLink] = createSignal<BotTemplateStatusResult | null>(activeTemplateLink());
    const view = renderPanel({
      publicPagesEnabled: true,
      templateLink: () => link(),
      onTemplateLinkChanged: async () => {
        setLink(revokedTemplateLink());
      },
    });
    const scope = within(view.container);
    flush(() => fireEvent.click(scope.getByRole("button", { name: "Revoke link" })));
    flush(() => fireEvent.click(scope.getByRole("button", { name: "Revoke link" })));

    await waitFor(() => {
      expect(view.container.textContent).toContain("This link no longer works");
    });
    await waitFor(() => {
      const active = document.activeElement;
      expect(active).not.toBe(document.body);
      expect(active).toBeInstanceOf(HTMLElement);
      expect(panel(view).contains(active as Node)).toBe(true);
    });
    expect(document.activeElement).toBe(panel(view));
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
    expect(view.container.querySelector("[data-bot-share]")).toBeTruthy();
  });

  it("shows no link section before the first publish", () => {
    const view = renderPanel({
      publicPagesEnabled: true,
      templateLink: { bot: space.bot.id },
      onShareAsTemplate: vi.fn(),
    });
    expect(view.container.querySelector("[data-bot-template-link]")).toBeNull();
    expect(view.container.querySelector("[data-bot-share]")).toBeTruthy();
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
    working_dir: "/work",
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

  it("opens the Computer settings page from a Bot Computer deep link", async () => {
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer: space.computer,
      computers: space.computers,
      initialTab: "computer",
    });
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("computer"));
    expect(view.container.querySelector('[data-bot-page="computer"]')).toBeTruthy();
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
    expect(group.textContent).toContain("Computer MCP from Studio Laptop");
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

  it("shows an empty local-tools entry with a settings link for an owned Local Computer, and hides it for SSH", async () => {
    const onOpenComputerSettings = vi.fn();
    const computer = localComputer({ mcp_servers: [] });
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
    expect(group.textContent).toContain("Computer MCP from Studio Laptop");
    expect(group.textContent).toContain(
      "No Computer MCP servers are configured on Studio Laptop yet.",
    );
    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Open Studio Laptop settings" })),
    );
    expect(onOpenComputerSettings).toHaveBeenCalledWith("p1");

    cleanup();
    const sshComputer = {
      ...localComputer({ mcp_servers: [] }),
      id: "ssh-1",
      kind: "ssh" as const,
      name: "Remote Box",
    };
    const sshView = renderPanel({
      bot: { ...space.bot, computer: "ssh-1" },
      computer: sshComputer,
      computers: [sshComputer],
      onOpenComputerSettings,
    });
    flush(() =>
      fireEvent.click(sshView.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(sshView.container.querySelector('[data-bot-tab="tools"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        sshView.container.querySelector('[data-bot-tab="tools"]') as HTMLButtonElement,
      ),
    );
    await waitFor(() =>
      expect(sshView.container.querySelector(".bot-panel")?.getAttribute("data-bot-section")).toBe(
        "tools",
      ),
    );
    expect(sshView.container.querySelector(".bot-tools-computer")).toBeNull();
  });

  it("toggles installed packages whole and standalone MCP servers directly in Bot tools", async () => {
    const onToggleTools = vi.fn(async () => true);
    const view = renderPanel({
      bot: { ...space.bot, mcps: ["s1"], skills: [] },
      packages: [
        {
          plugin: "g1",
          name: "Reports",
          version: "1.0.0",
          commit: null,
          digest: "d1",
          source: "https://index.example.com",
          enabled: true,
          servers: [{ server: "s3", name: "reports-mcp" }],
          skills: [{ skill: "k1", name: "weekly-report" }],
          icon: null,
        },
      ],
      mcps: [
        {
          server: "s1",
          name: "Search",
          transport: "streamable-http",
          url: "https://search.example.com/mcp",
          scope: "space",
          user: null,
          by: "u1",
          by_name: "Ada",
          connected: true,
          credential: "space",
        },
        {
          server: "s3",
          name: "reports-mcp",
          transport: "streamable-http",
          url: "https://reports.example.com/mcp",
          scope: "space",
          user: null,
          by: "u1",
          by_name: "Ada",
          connected: true,
          credential: "space",
          plugin: "g1",
        },
      ],
      skills: [
        {
          id: "k1",
          name: "weekly-report",
          description: "Weekly report",
          body: "",
          scripts: [],
          library: "space",
          bot: null,
          plugin: "g1",
        },
      ],
      onToggleTools,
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
      expect(view.container.querySelector('[data-bot-tool-package="g1"]')).toBeTruthy(),
    );
    const pkgSwitch = view.container.querySelector<HTMLInputElement>(
      '[data-bot-tool-package="g1"] input[type="checkbox"]',
    );
    if (!pkgSwitch) throw new Error("missing package switch");
    expect(pkgSwitch.checked).toBe(false);
    flush(() => fireEvent.click(pkgSwitch));
    expect(onToggleTools).toHaveBeenCalledWith(["s3"], ["k1"], true);

    const serverSwitch = view.container.querySelector<HTMLInputElement>(
      '[data-bot-tool-server="s1"] input[type="checkbox"]',
    );
    if (!serverSwitch) throw new Error("missing server switch");
    expect(serverSwitch.checked).toBe(true);
    flush(() => fireEvent.click(serverSwitch));
    expect(onToggleTools).toHaveBeenCalledWith(["s1"], [], false);
  });

  it("distinguishes Worker-backed vs Process-local Hosted Computers, disabled packages, and failed package servers", async () => {
    const onOpenComputerSettings = vi.fn();
    const hosted = {
      ...localComputer({ mcp_servers: [] }),
      id: "h1",
      kind: "hosted" as const,
      name: "Cloud Box",
    };
    // Process-local Hosted (computeSupported = false) hides empty local-tools section.
    const processLocal = renderPanel({
      bot: { ...space.bot, computer: "h1" },
      computer: hosted,
      computers: [hosted],
      computeSupported: false,
      onOpenComputerSettings,
    });
    flush(() =>
      fireEvent.click(
        processLocal.container.querySelector("[data-bot-advanced]") as HTMLButtonElement,
      ),
    );
    await waitFor(() =>
      expect(processLocal.container.querySelector('[data-bot-tab="tools"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        processLocal.container.querySelector('[data-bot-tab="tools"]') as HTMLButtonElement,
      ),
    );
    await waitFor(() =>
      expect(
        processLocal.container.querySelector(".bot-panel")?.getAttribute("data-bot-section"),
      ).toBe("tools"),
    );
    expect(processLocal.container.querySelector(".bot-tools-computer")).toBeNull();

    cleanup();
    // Worker-backed Hosted (computeSupported = true) shows empty local-tools entry + failed package state pill.
    const workerBacked = renderPanel({
      bot: { ...space.bot, computer: "h1" },
      computer: hosted,
      computers: [hosted],
      computeSupported: true,
      onOpenComputerSettings,
      onToggleTools: vi.fn(async () => true),
      packages: [
        {
          plugin: "g-fail",
          name: "BrokenPkg",
          version: "1.0.0",
          commit: null,
          digest: "d1",
          source: "https://index.example.com",
          enabled: true,
          servers: [{ server: "s-fail", name: "broken-mcp" }],
          skills: [],
          icon: null,
        },
        {
          plugin: "g-off",
          name: "DisabledPkg",
          version: "1.0.0",
          commit: null,
          digest: "d2",
          source: "https://index.example.com",
          enabled: false,
          servers: [{ server: "s-off", name: "off-mcp" }],
          skills: [],
          icon: null,
        },
      ],
      mcps: [
        {
          server: "s-fail",
          name: "broken-mcp",
          transport: "streamable-http",
          url: "https://broken.example.com/mcp",
          scope: "space",
          user: null,
          by: "u1",
          by_name: "Ada",
          connected: false,
          reason: "unreachable",
          credential: "none",
          plugin: "g-fail",
        },
        {
          server: "s-off",
          name: "off-mcp",
          transport: "streamable-http",
          url: "https://off.example.com/mcp",
          scope: "space",
          user: null,
          by: "u1",
          by_name: "Ada",
          connected: true,
          credential: "space",
          plugin: "g-off",
        },
      ],
    });
    flush(() =>
      fireEvent.click(
        workerBacked.container.querySelector("[data-bot-advanced]") as HTMLButtonElement,
      ),
    );
    await waitFor(() =>
      expect(workerBacked.container.querySelector('[data-bot-tab="tools"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        workerBacked.container.querySelector('[data-bot-tab="tools"]') as HTMLButtonElement,
      ),
    );
    await waitFor(() =>
      expect(workerBacked.container.querySelector(".bot-tools-computer")).toBeTruthy(),
    );
    expect(
      workerBacked.container.querySelector('[data-bot-tool-package="g-fail"]')?.textContent,
    ).toContain("Connection failed");
    const disabledSwitch = workerBacked.container.querySelector<HTMLInputElement>(
      '[data-bot-tool-package="g-off"] input[type="checkbox"]',
    );
    expect(disabledSwitch?.disabled).toBe(true);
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

describe("the Bot's MCP identity", () => {
  const identityServer: McpServer = {
    server: "s1",
    name: "GitHub",
    transport: "streamable-http",
    url: "https://api.githubcopilot.com/mcp/",
    scope: "space",
    user: null,
    by: "u1",
    by_name: "Ada",
    connected: false,
    credential: "none",
    reason: "auth_required",
  };
  const members = () => spaceUsers(member("u2", "Grace"));

  async function openTools(view: View) {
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
      expect(view.container.querySelector('[data-bot-page="tools"]')).toBeTruthy(),
    );
  }

  it("hides the Bot identity entry for the Primary Bot", async () => {
    const view = renderPanel({
      bot: { ...space.bot, primary: true, mcps: ["s1"] },
      users: members(),
      mcps: [identityServer],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: vi.fn(async () => true),
      onClearBotMcpCredential: vi.fn(async () => true),
    });
    await openTools(view);
    expect(view.container.querySelector("[data-bot-mcp-identity]")).toBeNull();
    expect(view.container.textContent).not.toContain(t("bot.tools.identity.badge"));
  });

  it("hides the Bot identity entry in a single-member Space", async () => {
    const view = renderPanel({
      bot: { ...space.bot, mcps: ["s1"] },
      users: spaceUsers(),
      mcps: [identityServer],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: vi.fn(async () => true),
      onClearBotMcpCredential: vi.fn(async () => true),
    });
    await openTools(view);
    expect(view.container.querySelector("[data-bot-mcp-identity]")).toBeNull();
    expect(view.container.textContent).not.toContain(t("bot.tools.identity.badge"));
  });

  it("lets the owner configure and clear a Bot identity", async () => {
    const onSet = vi.fn(async () => true);
    const onClear = vi.fn(async () => true);
    const view = renderPanel({
      bot: { ...space.bot, mcps: ["s1"] },
      users: members(),
      mcps: [identityServer],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: onSet,
      onClearBotMcpCredential: onClear,
    });
    await openTools(view);
    const row = view.container.querySelector<HTMLElement>('[data-bot-tool-server="s1"]');
    if (!row) throw new Error("no identity row");
    expect(row.textContent).toContain(t("plugins.connection.authRequired"));
    flush(() =>
      fireEvent.click(within(row).getByRole("button", { name: t("bot.tools.identity.configure") })),
    );
    flush(() => fireEvent.click(within(row).getByLabelText(t("bot.tools.identity.useBot"))));
    const token = within(row).getByLabelText(t("bot.tools.identity.tokenLabel"));
    expect((token as HTMLInputElement).placeholder).toBe("");
    flush(() => fireEvent.input(token, { target: { value: "ghp-bot-token" } }));
    const save = within(row).getByRole("button", { name: t("bot.tools.identity.save") });
    expect((save as HTMLButtonElement).disabled).toBe(false);
    flush(() => fireEvent.click(save));
    await waitFor(() => expect(onSet).toHaveBeenCalledWith("s1", "ghp-bot-token"));
    view.unmount();

    const configured = renderPanel({
      bot: { ...space.bot, mcps: ["s1"], mcp_bot_credentials: ["s1"] },
      users: members(),
      mcps: [identityServer],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: onSet,
      onClearBotMcpCredential: onClear,
    });
    await openTools(configured);
    const configuredRow = configured.container.querySelector<HTMLElement>(
      '[data-bot-tool-server="s1"]',
    );
    if (!configuredRow) throw new Error("no configured identity row");
    expect(within(configuredRow).getByText(t("bot.tools.identity.badge"))).toBeTruthy();
    expect(configuredRow.textContent).not.toContain(t("plugins.connection.authRequired"));
    flush(() =>
      fireEvent.click(
        within(configuredRow).getByRole("button", { name: t("bot.tools.identity.configure") }),
      ),
    );
    flush(() =>
      fireEvent.click(
        within(configuredRow).getByRole("button", { name: t("bot.tools.identity.clear") }),
      ),
    );
    await waitFor(() => expect(onClear).toHaveBeenCalledWith("s1"));
  });

  it("shows the Bot identity badge to a shared reader without owner controls", async () => {
    const view = renderPanel({
      bot: {
        ...space.bot,
        owner: "u2",
        access: { kind: "named", users: ["u1"] },
        mcps: ["s1"],
        mcp_bot_credentials: ["s1"],
      },
      users: members(),
      mcps: [identityServer],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: vi.fn(async () => true),
      onClearBotMcpCredential: vi.fn(async () => true),
    });
    await openTools(view);
    const row = view.container.querySelector<HTMLElement>('[data-bot-tool-server="s1"]');
    if (!row) throw new Error("no shared identity row");
    expect(row.textContent).toContain(t("bot.tools.identity.badge"));
    expect(
      within(row).queryByRole("button", { name: t("bot.tools.identity.configure") }),
    ).toBeNull();
    expect(row.textContent).not.toContain(t("plugins.connection.authRequired"));
  });

  it("hides the Bot identity entry for a public no-auth server whose OAuth fields are null", async () => {
    const publicServer = {
      ...identityServer,
      name: "Public Docs",
      connected: true,
      credential: "none",
      reason: undefined,
      oauth_client: null,
      space_oauth_client: null,
      plugin: null,
    } as unknown as McpServer;
    const view = renderPanel({
      bot: { ...space.bot, mcps: ["s1"] },
      users: members(),
      mcps: [publicServer],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: vi.fn(async () => true),
      onClearBotMcpCredential: vi.fn(async () => true),
    });
    await openTools(view);
    const row = view.container.querySelector<HTMLElement>('[data-bot-tool-server="s1"]');
    if (!row) throw new Error("no public server row");
    expect(row.textContent).toContain("Public Docs");
    expect(row.querySelector("[data-bot-mcp-identity]")).toBeNull();
    expect(row.textContent).not.toContain(t("bot.tools.identity.badge"));
    expect(
      within(row).queryByRole("button", { name: t("bot.tools.identity.configure") }),
    ).toBeNull();
  });

  it("excludes personal mailbox plugin servers from Bot identity", async () => {
    const packageOf = (plugin: string, name: string, serverId: string): InstalledPlugin => ({
      plugin,
      name,
      version: "1.0.0",
      commit: null,
      digest: "d1",
      source: "https://index.example.com",
      enabled: true,
      servers: [{ server: serverId, name: `${name}-mcp` }],
      skills: [],
      icon: null,
    });
    const pluginServer = (serverId: string, plugin: string): McpServer => ({
      server: serverId,
      name: `${plugin}-mcp`,
      transport: "streamable-http",
      url: `https://${plugin}.example.com/mcp`,
      scope: "space",
      user: null,
      by: "u1",
      by_name: "Ada",
      connected: false,
      credential: "none",
      reason: "auth_required",
      plugin,
    });
    const view = renderPanel({
      bot: { ...space.bot, mcps: ["g-mail", "f-mail"] },
      users: members(),
      packages: [packageOf("g-mail", "gmail", "g-mail"), packageOf("f-mail", "fastmail", "f-mail")],
      mcps: [pluginServer("g-mail", "g-mail"), pluginServer("f-mail", "f-mail")],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: vi.fn(async () => true),
      onClearBotMcpCredential: vi.fn(async () => true),
    });
    await openTools(view);
    for (const plugin of ["g-mail", "f-mail"]) {
      const row = view.container.querySelector<HTMLElement>(`[data-bot-tool-package="${plugin}"]`);
      if (!row) throw new Error(`no ${plugin} package row`);
      expect(row.querySelector("[data-bot-mcp-identity]")).toBeNull();
      expect(
        within(row).queryByRole("button", { name: t("bot.tools.identity.configure") }),
      ).toBeNull();
      expect(row.textContent).not.toContain(t("bot.tools.identity.badge"));
    }
  });

  it("suppresses a package server's auth-required pill when the Bot identity is configured", async () => {
    const packageServer: McpServer = {
      ...identityServer,
      server: "s2",
      name: "Reports MCP",
      plugin: "g1",
      reason: "auth_required",
    };
    const view = renderPanel({
      bot: { ...space.bot, mcps: ["s2"], mcp_bot_credentials: ["s2"] },
      users: members(),
      packages: [
        {
          plugin: "g1",
          name: "Reports",
          version: "1.0.0",
          commit: null,
          digest: "d1",
          source: "https://index.example.com",
          enabled: true,
          servers: [{ server: "s2", name: "Reports MCP" }],
          skills: [],
          icon: null,
        },
      ],
      mcps: [packageServer],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: vi.fn(async () => true),
      onClearBotMcpCredential: vi.fn(async () => true),
    });
    await openTools(view);
    const row = view.container.querySelector<HTMLElement>('[data-bot-tool-package="g1"]');
    if (!row) throw new Error("no package row");
    expect(row.textContent).toContain(t("bot.tools.identity.badge"));
    expect(row.textContent).not.toContain(t("plugins.connection.authRequired"));
    expect(row.querySelector("[data-bot-mcp-identity]")).toBeTruthy();
  });

  it("keeps a configured Bot identity visible and clearable in a single-member Space", async () => {
    const onClear = vi.fn(async () => true);
    const view = renderPanel({
      bot: { ...space.bot, mcps: ["s1"], mcp_bot_credentials: ["s1"] },
      users: spaceUsers(),
      mcps: [identityServer],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: vi.fn(async () => true),
      onClearBotMcpCredential: onClear,
    });
    await openTools(view);
    const row = view.container.querySelector<HTMLElement>('[data-bot-tool-server="s1"]');
    if (!row) throw new Error("no configured identity row");
    expect(within(row).getByText(t("bot.tools.identity.badge"))).toBeTruthy();
    flush(() =>
      fireEvent.click(within(row).getByRole("button", { name: t("bot.tools.identity.configure") })),
    );
    flush(() =>
      fireEvent.click(within(row).getByRole("button", { name: t("bot.tools.identity.clear") })),
    );
    await waitFor(() => expect(onClear).toHaveBeenCalledWith("s1"));
  });

  it("names each identity control when a package has more than one identity server", async () => {
    const suiteServer = (serverId: string, name: string): McpServer => ({
      ...identityServer,
      server: serverId,
      name,
      plugin: "g-suite",
    });
    const view = renderPanel({
      bot: { ...space.bot, mcps: ["s1", "s2"] },
      users: members(),
      packages: [
        {
          plugin: "g-suite",
          name: "Suite",
          version: "1.0.0",
          commit: null,
          digest: "d1",
          source: "https://index.example.com",
          enabled: true,
          servers: [
            { server: "s1", name: "GitHub" },
            { server: "s2", name: "Linear" },
          ],
          skills: [],
          icon: null,
        },
      ],
      mcps: [suiteServer("s1", "GitHub"), suiteServer("s2", "Linear")],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: vi.fn(async () => true),
      onClearBotMcpCredential: vi.fn(async () => true),
    });
    await openTools(view);
    const row = view.container.querySelector<HTMLElement>('[data-bot-tool-package="g-suite"]');
    if (!row) throw new Error("no suite package row");
    const controls = [...row.querySelectorAll<HTMLElement>("[data-bot-mcp-identity]")];
    expect(controls.map((control) => control.getAttribute("data-bot-mcp-identity"))).toEqual([
      "s1",
      "s2",
    ]);
    for (const [id, name] of [
      ["s1", "GitHub"],
      ["s2", "Linear"],
    ] as const) {
      const control = row.querySelector<HTMLElement>(`[data-bot-mcp-identity="${id}"]`);
      if (!control) throw new Error(`no identity control for ${id}`);
      expect(within(control).getByText(name)).toBeTruthy();
      flush(() =>
        fireEvent.click(
          within(control).getByRole("button", {
            name: t("bot.tools.identity.configureNamed", { name }),
          }),
        ),
      );
      expect(control.querySelector("fieldset")?.getAttribute("aria-label")).toBe(
        t("bot.tools.identity.titleNamed", { name }),
      );
    }
  });

  it("clears a configured Bot identity when the owner switches back to the acting User's identity", async () => {
    const onSet = vi.fn(async () => true);
    const onClear = vi.fn(async () => true);
    const view = renderPanel({
      bot: { ...space.bot, mcps: ["s1"], mcp_bot_credentials: ["s1"] },
      users: members(),
      mcps: [identityServer],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: onSet,
      onClearBotMcpCredential: onClear,
    });
    await openTools(view);
    const row = view.container.querySelector<HTMLElement>('[data-bot-tool-server="s1"]');
    if (!row) throw new Error("no configured identity row");
    flush(() =>
      fireEvent.click(within(row).getByRole("button", { name: t("bot.tools.identity.configure") })),
    );
    flush(() => fireEvent.click(within(row).getByLabelText(t("bot.tools.identity.usingUser"))));
    flush(() =>
      fireEvent.click(within(row).getByRole("button", { name: t("bot.tools.identity.save") })),
    );
    await waitFor(() => expect(onClear).toHaveBeenCalledWith("s1"));
    expect(onSet).not.toHaveBeenCalled();
  });

  it("shows a configured identity missing from the server list to a shared reader by its ID", async () => {
    const view = renderPanel({
      bot: {
        ...space.bot,
        owner: "u2",
        access: { kind: "named", users: ["u1"] },
        mcps: ["s1", "ghost"],
        mcp_bot_credentials: ["s1", "ghost"],
      },
      users: members(),
      mcps: [identityServer],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: vi.fn(async () => true),
      onClearBotMcpCredential: vi.fn(async () => true),
    });
    await openTools(view);
    const knownRow = view.container.querySelector<HTMLElement>('[data-bot-tool-server="s1"]');
    if (!knownRow) throw new Error("no known shared identity row");
    expect(knownRow.textContent).toContain(t("bot.tools.identity.badge"));
    expect(
      within(knownRow).queryByRole("button", { name: t("bot.tools.identity.configure") }),
    ).toBeNull();

    const ghostRow = view.container.querySelector<HTMLElement>('[data-bot-tool-server="ghost"]');
    if (!ghostRow) throw new Error("no fallback shared identity row");
    expect(ghostRow.textContent).toContain("ghost");
    expect(ghostRow.querySelector('[data-bot-mcp-identity="ghost"]')).toBeTruthy();
    expect(within(ghostRow).getByText(t("bot.tools.identity.badge"))).toBeTruthy();
    expect(within(ghostRow).queryByRole("button")).toBeNull();
    expect(ghostRow.querySelector("fieldset")).toBeNull();
  });

  it("submits a replacement token with Enter and hints that a saved token is replaced", async () => {
    const onSet = vi.fn(async () => true);
    const view = renderPanel({
      bot: { ...space.bot, mcps: ["s1"], mcp_bot_credentials: ["s1"] },
      users: members(),
      mcps: [identityServer],
      onToggleTools: vi.fn(async () => true),
      onSetBotMcpCredential: onSet,
      onClearBotMcpCredential: vi.fn(async () => true),
    });
    await openTools(view);
    const row = view.container.querySelector<HTMLElement>('[data-bot-tool-server="s1"]');
    if (!row) throw new Error("no configured identity row");
    flush(() =>
      fireEvent.click(within(row).getByRole("button", { name: t("bot.tools.identity.configure") })),
    );
    const token = within(row).getByLabelText(
      t("bot.tools.identity.tokenLabel"),
    ) as HTMLInputElement;
    expect(token.placeholder).toBe(t("bot.tools.identity.tokenPlaceholder"));
    const cancel = within(row).getByRole("button", { name: t("bot.tools.identity.cancel") });
    const clear = within(row).getByRole("button", { name: t("bot.tools.identity.clear") });
    const save = within(row).getByRole("button", { name: t("bot.tools.identity.save") });
    expect(cancel.getAttribute("type")).toBe("button");
    expect(clear.getAttribute("type")).toBe("button");
    expect(save.getAttribute("type")).toBe("button");

    flush(() => fireEvent.input(token, { target: { value: "new-token" } }));
    const form = token.closest("form");
    if (!form) throw new Error("no token form");
    const submit = new Event("submit", { bubbles: true, cancelable: true });
    flush(() => form.dispatchEvent(submit));
    expect(submit.defaultPrevented).toBe(true);
    await waitFor(() => expect(onSet).toHaveBeenCalledWith("s1", "new-token"));
  });
});

describe("sharing a Bot", () => {
  function renderLive(
    options: {
      bot?: Bot;
      users?: User[];
      models?: Model[];
      computer?: Computer | null;
      syncAccess?: boolean;
      holdAccess?: number;
      getSoloLocal?: () => boolean;
      onShareAsTemplate?: (bot: Bot) => void;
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
    const gates: (() => void)[] = [];
    let held = options.holdAccess ?? 0;
    const onAccess = vi.fn(async (access: BotAccess): Promise<WriteOutcome> => {
      accesses.push(access);
      if (refuseAccess) return { ok: false, error: accessFailure };
      if (held > 0) {
        held -= 1;
        await new Promise<void>((resolve) => gates.push(resolve));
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
      getBot: bot,
      getUsers: users,
      models: options.models,
      computer: options.computer,
      getSoloLocal: options.getSoloLocal,
      onAccess,
      onResponseMode,
      onShareAsTemplate: options.onShareAsTemplate,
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
        gates.shift()?.();
      },
    };
  }

  it("offers one Share entry in the identity row and keeps only the read-only access page for other readers", async () => {
    const live = renderLive({
      users: spaceUsers(member("u2", "Grace")),
      onShareAsTemplate: vi.fn(),
    });
    expect(shareButton(live.view).getAttribute("aria-label")).toBe(
      t("bot.share.action.aria", { name: space.bot.name }),
    );
    expect(live.view.container.querySelector("[data-bot-share-template]")).toBeNull();
    expect(live.view.container.querySelector('[data-bot-tab="share"]')).toBeNull();
    live.view.unmount();

    const primary = renderLive({
      bot: { ...space.bot, primary: true },
      onShareAsTemplate: vi.fn(),
    });
    expect(primary.view.container.querySelector("[data-bot-share]")).toBeNull();
    expect(primary.view.container.querySelector('[data-bot-tab="share"]')).toBeNull();
    primary.view.unmount();

    const reader = renderLive({
      bot: { ...space.bot, owner: "u2", access: { kind: "named", users: ["u1", "u2"] } },
      users: spaceUsers(member("u2", "Grace")),
      onShareAsTemplate: vi.fn(),
    });
    expect(reader.view.container.querySelector("[data-bot-share]")).toBeNull();
    const row = reader.view.container.querySelector<HTMLButtonElement>('[data-bot-tab="share"]');
    if (!row) throw new Error("no read-only access row");
    flush(() => fireEvent.click(row));
    await waitFor(() => expect(panel(reader.view).getAttribute("data-bot-section")).toBe("share"));
    expect(reader.view.container.textContent).toContain(t("bot.settings.access"));
    expect(reader.view.container.textContent).toContain(t("bot.access.named"));
    const memberRow = reader.view.container.querySelector("[data-bot-access-member]");
    expect(memberRow?.textContent).toContain(t("bot.access.member.you", { name: "Ada" }));
    expect(reader.view.container.querySelector("[data-bot-share-save]")).toBeNull();
    expect(reader.view.container.querySelector('input[name="bot_access"]')).toBeNull();
  });

  it("keeps faces still while picking and saves named people explicitly", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")) });
    openShare(live.view);
    const order = faceOrder();
    expect(order).toEqual(["u2", "u3"]);

    const linus = shareAvatar("u3");
    flush(() => fireEvent.click(linus));
    expect(faceOrder()).toEqual(order);
    expect(linus.getAttribute("aria-pressed")).toBe("true");
    expect(shareSaveButton().textContent).toBe(t("bot.share.apply.inviteOne", { name: "Linus" }));
    expect(live.accesses).toEqual([]);

    flush(() => fireEvent.click(shareSaveButton()));
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "named", users: ["u3"] }]));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
    // The saved named person leads the faces on the next visit and the home's
    // Share badge names a real current person.
    expect(shareButton(live.view).querySelector(".bot-settings__share-face")?.textContent).toBe(
      "L",
    );
    openShare(live.view);
    expect(faceOrder()).toEqual(["u3", "u2"]);
    flush(() => fireEvent.click(shareAvatar("u2")));
    expect(shareSaveButton().textContent).toBe(t("bot.share.apply.inviteOne", { name: "Grace" }));
    flush(() => fireEvent.click(shareSaveButton()));
    await waitFor(() =>
      expect(live.accesses.at(-1)).toEqual({ kind: "named", users: ["u2", "u3"] }),
    );
  });

  it("keeps individual picks named and only Everyone includes future Members after confirmation", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")) });
    openShare(live.view);
    flush(() => fireEvent.click(shareAvatar("u2")));
    flush(() => fireEvent.click(shareAvatar("u3")));
    expect(shareSaveButton().textContent).toBe(t("bot.share.apply.inviteMany", { count: 2 }));
    flush(() => fireEvent.click(shareSaveButton()));
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "named", users: ["u2", "u3"] }]));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
    live.view.unmount();

    const second = renderLive({ users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")) });
    openShare(second.view);
    openDirectory();
    expect(directory().textContent).toContain(t("bot.access.everyone"));
    expect(directory().textContent).toContain(t("bot.share.allFutureNote"));
    flush(() => fireEvent.click(directoryRow("share_all")));
    expect(shareSaveButton().textContent).toBe(t("bot.share.apply.everyone"));
    flush(() => fireEvent.click(shareSaveButton()));
    const confirm = alertDialog();
    expect(confirm.textContent).toContain(
      t("bot.share.confirmEveryone.title", { name: space.bot.name }),
    );
    expect(confirm.textContent).toContain(t("bot.share.confirmEveryone.note"));
    expect(second.accesses).toEqual([]);

    flush(() => fireEvent.click(dialogButton(confirm, t("common.cancel"))));
    expect(document.querySelector('[role="alertdialog"]')).toBeNull();
    expect(second.accesses).toEqual([]);

    flush(() => fireEvent.click(shareSaveButton()));
    flush(() =>
      fireEvent.click(dialogButton(alertDialog(), t("bot.share.confirmEveryone.confirm"))),
    );
    await waitFor(() => expect(second.accesses).toEqual([{ kind: "everyone" }]));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
  });

  it("makes the Bot private only after confirmation and never from a Member leaving", async () => {
    const live = renderLive({
      bot: { ...space.bot, access: { kind: "named", users: ["u2"] } },
      users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")),
    });
    openShare(live.view);
    expect(shareAvatar("u2").getAttribute("aria-pressed")).toBe("true");
    expect(shareSaveButton().disabled).toBe(true);
    expect(shareSaveButton().textContent).toBe(t("bot.share.state.named", { names: "Grace" }));

    flush(() => fireEvent.click(shareAvatar("u2")));
    expect(shareSaveButton().textContent).toBe(t("bot.share.apply.private"));
    flush(() => fireEvent.click(shareSaveButton()));
    const confirm = alertDialog();
    expect(confirm.textContent).toContain(
      t("bot.share.confirmPrivate.title", { name: space.bot.name }),
    );
    flush(() => fireEvent.click(dialogButton(confirm, t("common.cancel"))));
    expect(live.accesses).toEqual([]);
    flush(() => fireEvent.click(shareSaveButton()));
    flush(() =>
      fireEvent.click(dialogButton(alertDialog(), t("bot.share.confirmPrivate.confirm"))),
    );
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "owner_only" }]));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
    live.view.unmount();

    // The last named Member leaves the Space: the draft is pruned without
    // becoming a private save and the save button stays disabled.
    const left = renderLive({
      bot: { ...space.bot, access: { kind: "named", users: ["u2"] } },
      users: spaceUsers(member("u2", "Grace")),
    });
    openShare(left.view);
    expect(shareSaveButton().disabled).toBe(true);
    left.setUsers(spaceUsers());
    await waitFor(() =>
      expect(shareSheet().querySelector('[data-bot-share-avatar="u2"]')).toBeNull(),
    );
    expect(shareSaveButton().disabled).toBe(true);
    expect(left.accesses).toEqual([]);
    expect(shareSaveButton().textContent).toBe(t("bot.share.state.private"));
    expect(shareSheet().textContent).toContain(t("bot.access.named.empty"));
  });

  it("can revoke Everyone before a new member joins an empty roster", async () => {
    const live = renderLive({
      bot: { ...space.bot, access: { kind: "everyone" } },
      users: spaceUsers(),
    });
    openShare(live.view);
    const everyone = shareSheet().querySelector<HTMLInputElement>('input[name="share_all"]');
    if (!everyone?.checked) throw new Error("no way to stop sharing with future members");
    flush(() => fireEvent.click(everyone));
    flush(() => fireEvent.click(shareSaveButton()));
    expect(live.accesses).toEqual([]);
    flush(() =>
      fireEvent.click(dialogButton(alertDialog(), t("bot.share.confirmPrivate.confirm"))),
    );
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "owner_only" }]));
  });

  it("follows authoritative revocations and never grants a revoked person on the next edit", async () => {
    const live = renderLive({
      bot: { ...space.bot, access: { kind: "named", users: ["u2"] } },
      users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")),
    });
    openShare(live.view);
    flush(() => fireEvent.click(shareAvatar("u3")));
    expect(shareSaveButton().disabled).toBe(false);

    live.setBot((known) => ({ ...known, access: { kind: "owner_only" } }));
    await waitFor(() => expect(shareAvatar("u2").getAttribute("aria-pressed")).toBe("false"));
    expect(shareAvatar("u3").getAttribute("aria-pressed")).toBe("false");
    expect(shareSaveButton().disabled).toBe(true);

    flush(() => fireEvent.click(shareAvatar("u3")));
    expect(shareSaveButton().textContent).toBe(t("bot.share.apply.inviteOne", { name: "Linus" }));
    flush(() => fireEvent.click(shareSaveButton()));
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "named", users: ["u3"] }]));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
    live.view.unmount();

    // A new Member appearing during a named draft is not granted silently.
    const joined = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    openShare(joined.view);
    flush(() => fireEvent.click(shareAvatar("u2")));
    joined.setUsers(spaceUsers(member("u2", "Grace"), member("u3", "Linus")));
    await waitFor(() => expect(faceOrder()).toContain("u3"));
    expect(shareAvatar("u3").getAttribute("aria-pressed")).toBe("false");
    flush(() => fireEvent.click(shareSaveButton()));
    await waitFor(() => expect(joined.accesses).toEqual([{ kind: "named", users: ["u2"] }]));
  });

  it("shows a newly joined Member as shared for everyone access", async () => {
    const live = renderLive({
      bot: { ...space.bot, access: { kind: "everyone" } },
      users: spaceUsers(member("u2", "Grace")),
    });
    openShare(live.view);
    expect(shareAvatar("u2").getAttribute("aria-pressed")).toBe("true");
    live.setUsers(spaceUsers(member("u2", "Grace"), member("u3", "Linus")));
    await waitFor(() => expect(faceOrder()).toContain("u3"));
    expect(shareAvatar("u3").getAttribute("aria-pressed")).toBe("true");
    expect(shareSaveButton().disabled).toBe(true);
  });

  it("does not hide a newer range behind a delayed Primary Bot withdrawal", async () => {
    const live = renderLive({
      bot: { ...space.bot, primary: true, access: { kind: "named", users: ["u2"] } },
      holdAccess: 1,
      syncAccess: false,
    });
    const reclaim = () => live.view.getByRole("button", { name: "Make it private" });
    flush(() => fireEvent.click(reclaim()));
    expect(reclaim().hasAttribute("disabled")).toBe(true);
    live.setBot((known) => ({ ...known, access: { kind: "named", users: ["u3"] } }));
    live.releaseAccess();
    await waitFor(() => expect(reclaim().hasAttribute("disabled")).toBe(false));
    expect(live.accesses).toEqual([{ kind: "owner_only" }]);
  });

  it("shows only resolved saved names on the Share button", () => {
    const live = renderLive({
      bot: { ...space.bot, access: { kind: "named", users: ["u2", "u9"] } },
      users: spaceUsers(member("u2", "Grace")),
    });
    const badge = live.view.container.querySelector(".bot-settings__share-badge--faces");
    expect(badge?.textContent).toContain("G");
    expect(badge?.textContent).not.toContain("u9");
    expect(badge?.querySelectorAll(".bot-settings__share-face")).toHaveLength(1);
  });

  it("keeps a refused save as a draft with the current range and retries", async () => {
    const live = renderLive({
      users: spaceUsers(member("u2", "Grace")),
      onShareAsTemplate: vi.fn(),
    });
    openShare(live.view);
    live.refuseAccess(true);
    flush(() => fireEvent.click(shareAvatar("u2")));
    flush(() => fireEvent.click(shareSaveButton()));
    // The refusal names the Space's reason and the range it still holds, in
    // the owner's words, while the pick stays a draft.
    const error = await waitFor(() => shareError());
    expect(error.getAttribute("role")).toBe("alert");
    expect(error.textContent).toBe(
      t("bot.access.save.error", {
        reason: t("error.permission"),
        access: t("bot.access.onlyYou"),
      }),
    );
    expect(error.textContent).not.toContain(t("bot.access.ownerOnly"));
    flush(() => fireEvent.click(shareMode("copy")));
    flush(() => fireEvent.click(shareMode("use")));
    expect(shareError().textContent).toContain(t("error.permission"));
    expect(shareAvatar("u2").getAttribute("aria-pressed")).toBe("true");
    expect(shareSaveButton().textContent).toBe(t("bot.access.save.retry"));
    expect(shareSaveButton().disabled).toBe(false);
    expect(document.querySelector("[data-bot-share-sheet]")).toBeTruthy();

    live.refuseAccess(false);
    flush(() => fireEvent.click(shareSaveButton()));
    await waitFor(() => expect(live.accesses.length).toBe(2));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
    expect(live.accesses.at(-1)).toEqual({ kind: "named", users: ["u2"] });
  });

  it("does not treat a missing access result as an accepted save", async () => {
    // JavaScript callers can still return nothing; only an explicit successful
    // outcome is the write result the sheet may call saved.
    const onAccess = vi.fn(() => undefined as unknown as WriteOutcome);
    const view = renderPanel({ users: spaceUsers(member("u2", "Grace")), onAccess });
    openShare(view);
    flush(() => fireEvent.click(shareAvatar("u2")));
    flush(() => fireEvent.click(shareSaveButton()));
    await waitFor(() => expect(onAccess).toHaveBeenCalledWith({ kind: "named", users: ["u2"] }));

    // Nothing was saved: the sheet stays open with the refusal and the pick.
    await waitFor(() => expect(shareError()).toBeTruthy());
    expect(shareAvatar("u2").getAttribute("aria-pressed")).toBe("true");
    expect(shareSaveButton().textContent).toBe(t("bot.access.save.retry"));
  });

  it.each([
    { key: "bot.access.missing" },
    "bot_sharing_failed",
    "Error: E_BOT_SHARING",
    new ProtocolError("internal_failure", "E_BOT_SHARING"),
  ])("uses a calm fallback instead of an unknown refusal or code (%#)", async (reason) => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    openShare(live.view);
    live.failAccess(reason);
    flush(() => fireEvent.click(shareAvatar("u2")));
    flush(() => fireEvent.click(shareSaveButton()));

    const error = await waitFor(() => shareError());
    expect(error.textContent).toBe(
      t("bot.access.save.error.fallback", { access: t("bot.access.onlyYou") }),
    );
    expect(error.textContent).not.toContain("bot.access.");
    expect(error.textContent).not.toContain("bot_sharing_failed");
    expect(error.textContent).not.toContain("E_BOT_SHARING");
    expect(error.textContent).not.toContain("undefined");
  });

  it("clears a refused draft when the owner returns to the current range", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    openShare(live.view);
    live.refuseAccess(true);
    flush(() => fireEvent.click(shareAvatar("u2")));
    flush(() => fireEvent.click(shareSaveButton()));
    await waitFor(() => shareError());

    // Taking the refused person back out returns the draft to the range the
    // Space holds: the stale refusal leaves with it and there is nothing to save.
    flush(() => fireEvent.click(shareAvatar("u2")));
    await waitFor(() => expect(shareSheet().querySelector("[data-bot-access-error]")).toBeNull());
    expect(shareSaveButton().textContent).toBe(t("bot.share.state.private"));
    expect(shareSaveButton().disabled).toBe(true);
    expect(live.accesses).toEqual([{ kind: "named", users: ["u2"] }]);
  });

  it("distinguishes the owner's private choice from a reader's owner-only range", () => {
    // The owner's sheet speaks from the owner's own side.
    const owner = renderPanel({ users: spaceUsers(member("u2", "Grace")) });
    openShare(owner);
    expect(shareSaveButton().textContent).toBe(t("bot.share.state.private"));
    expect(shareSheet().textContent).toContain("Only you");
    expect(shareSheet().textContent).not.toContain("Only the owner");
    owner.unmount();

    // The reader's page says whose choice the private range is.
    const reader = renderPanel({
      bot: { ...space.bot, owner: "u2", access: { kind: "owner_only" } },
      initialTab: "share",
    });
    expect(reader.container.textContent).toContain("Only the owner");
    expect(reader.container.textContent).not.toContain("Only you");
    expect(reader.container.querySelector("[data-bot-share]")).toBeNull();
  });

  it("uses 仅自己 only for the owner's private choice and 仅所有者 for a reader", async () => {
    flush(() => setLocale("zh-CN"));
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    openShare(live.view);
    expect(shareSaveButton().textContent).toBe(t("bot.share.state.private"));
    live.refuseAccess(true);
    flush(() => fireEvent.click(shareAvatar("u2")));
    flush(() => fireEvent.click(shareSaveButton()));

    const error = await waitFor(() => shareError());
    expect(error.textContent).toBe(
      t("bot.access.save.error", {
        reason: t("error.permission"),
        access: t("bot.access.onlyYou"),
      }),
    );
    expect(error.textContent).toContain("当前仍为：仅自己。");
    expect(error.textContent).not.toContain("仅所有者");
    live.view.unmount();

    const reader = renderPanel({
      bot: { ...space.bot, owner: "u2", access: { kind: "owner_only" } },
      initialTab: "share",
    });
    expect(reader.container.textContent).toContain("仅所有者");
    expect(reader.container.textContent).not.toContain("仅自己");
  });

  it("blocks editing and closing while an access save is on its way", async () => {
    const live = renderLive({
      users: spaceUsers(member("u2", "Grace")),
      holdAccess: 1,
    });
    openShare(live.view);
    flush(() => fireEvent.click(shareAvatar("u2")));
    flush(() => fireEvent.click(shareSaveButton()));
    await waitFor(() => expect(shareSaveButton().textContent).toBe(t("bot.access.saving")));
    expect(shareSaveButton().disabled).toBe(true);
    expect(shareAvatar("u2").disabled).toBe(true);
    expect(shareSheet().querySelector<HTMLButtonElement>(".dialog__close")?.disabled).toBe(true);

    live.releaseAccess();
    await waitFor(() => expect(live.accesses).toEqual([{ kind: "named", users: ["u2"] }]));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
  });

  it("states machine risk and saved memory once sharing, and blocks a Personal Model share", async () => {
    const live = renderLive({
      bot: { ...space.bot, owner_memory_count: 2 },
      users: spaceUsers(member("u2", "Grace")),
      computer: ownComputer(),
    });
    openShare(live.view);
    expect(document.querySelector("[data-sharing-risk-note]")).toBeNull();
    expect(document.querySelector("[data-shared-memory-note]")).toBeNull();
    flush(() => fireEvent.click(shareAvatar("u2")));
    await waitFor(() =>
      expect(document.querySelector("[data-sharing-risk-note]")?.textContent).toContain(
        t("bot.access.risk", { owner: space.account.display_name }),
      ),
    );
    expect(shareSheet().querySelector("button[data-shared-memory-note]")?.textContent).toContain(
      t("bot.share.sharedMemory", { count: 2 }),
    );
    live.view.unmount();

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
    const locked = renderLive({
      bot: { ...space.bot, uses_personal_model: true },
      models: [personal],
      users: spaceUsers(member("u2", "Grace")),
    });
    openShare(locked.view);
    flush(() => fireEvent.click(shareAvatar("u2")));
    await waitFor(() =>
      expect(document.querySelector("[data-personal-model-note]")?.textContent).toContain(
        t("bot.access.personalModelWarning"),
      ),
    );
    expect(shareSaveButton().disabled).toBe(true);
    const switchModel = [...shareSheet().querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === t("bot.share.switchModel"),
    );
    if (!switchModel) throw new Error("no switch-model control");
    flush(() => fireEvent.click(switchModel));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
    expect(panel(locked.view).getAttribute("data-bot-section")).toBe("info");
    expect(locked.view.container.querySelector(".bot-model__trigger")).toBeTruthy();
  });

  it("copies an outside-Space Bot invitation link and switches a Personal Model in place", async () => {
    const createInvite = vi.spyOn(api, "createSpaceInvitation").mockResolvedValue({
      url: "https://space.example/join/bot-token",
      invitation: {} as never,
    });
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });

    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    const personalModel: Model = {
      ...base,
      id: "m-personal",
      name: "personal-fast",
      display_name: "Personal Fast",
      scope: "personal",
      is_default: false,
    };
    const sharedDefault: Model = {
      ...base,
      id: "m-space",
      name: "space-default",
      display_name: "Space Default",
      scope: "space",
      is_default: true,
    };

    const [shownBot, setShownBot] = createSignal<Bot>({
      ...space.bot,
      model: "m-personal",
      uses_personal_model: true,
    });
    const view = renderPanel({
      users: spaceUsers(member("u2", "Grace")),
      getBot: shownBot,
      models: [personalModel, sharedDefault],
      onModel: async (model) => {
        setShownBot((current) => ({
          ...current,
          model,
          uses_personal_model: model === "m-personal",
        }));
        return true;
      },
    });
    openShare(view);
    // Personal Model blocks outside invite until switched.
    expect(shareSheet().querySelector("[data-bot-share-invite-link]")).toBeNull();
    flush(() => fireEvent.click(shareAvatar("u2")));
    await waitFor(() =>
      expect(shareSheet().querySelector("[data-bot-share-use-default-model]")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        shareSheet().querySelector<HTMLButtonElement>(
          "[data-bot-share-use-default-model]",
        ) as HTMLButtonElement,
      ),
    );
    // Stays in the Share sheet, clears the warning, and unlocks the invite link.
    await waitFor(() =>
      expect(shareSheet().querySelector("[data-personal-model-note]")).toBeNull(),
    );
    await waitFor(() => expect(shareSaveButton().disabled).toBe(false));
    const inviteButton = shareSheet().querySelector<HTMLButtonElement>(
      "[data-bot-share-invite-link]",
    );
    expect(inviteButton).toBeTruthy();
    flush(() => fireEvent.click(inviteButton as HTMLButtonElement));
    await waitFor(() => expect(createInvite).toHaveBeenCalledTimes(1));
    expect(createInvite.mock.calls[0]?.[4]).toEqual({ kind: "bot", id: "b1" });
    await waitFor(() =>
      expect(writeText).toHaveBeenCalledWith("https://space.example/join/bot-token"),
    );
    createInvite.mockRestore();
    Reflect.deleteProperty(navigator, "clipboard");
  });

  it("hides the one-click default model switch in Share when the default is credit-blocked or unusable", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    const personalModel: Model = {
      ...base,
      id: "m-personal",
      name: "personal-fast",
      display_name: "Personal Fast",
      scope: "personal",
      is_default: false,
    };
    const paidDeploymentDefault: Model = {
      ...base,
      id: "m-deploy-paid",
      name: "deploy-paid",
      display_name: "Deployment Paid",
      scope: "deployment",
      is_default: true,
      tools: true,
      pricing: { input: 2_500_000, output: 10_000_000 },
    };
    const freeDeploymentDefault: Model = {
      ...base,
      id: "m-deploy-free",
      name: "deploy-free",
      display_name: "Deployment Free",
      scope: "deployment",
      is_default: true,
      tools: true,
      pricing: { input: 0, output: 0 },
    };
    const disabledDefault: Model = {
      ...base,
      id: "m-disabled",
      name: "space-disabled",
      display_name: "Space Disabled",
      scope: "space",
      is_default: true,
      tools: true,
      overrides: { enabled: false },
    };
    const nonToolDefault: Model = {
      ...base,
      id: "m-notools",
      name: "space-notools",
      display_name: "Space NoTools",
      scope: "space",
      is_default: true,
      tools: false,
    };
    const botWithPersonal: Bot = {
      ...space.bot,
      model: "m-personal",
      uses_personal_model: true,
    };

    const credit = (overrides: Partial<AccountCreditSummary> = {}): AccountCreditSummary => ({
      granted_micro_usd: 1_000_000,
      spent_micro_usd: 500_000,
      compute_spent_micro_usd: 0,
      model_spent_micro_usd: 500_000,
      remaining_micro_usd: 500_000,
      low_credit: false,
      exhausted: false,
      suspended: false,
      global_paused: false,
      ...overrides,
    });
    const cases: {
      models: Model[];
      deploymentCredit: AccountCreditSummary | null;
    }[] = [
      {
        models: [personalModel, paidDeploymentDefault],
        deploymentCredit: credit({
          spent_micro_usd: 1_000_000,
          model_spent_micro_usd: 1_000_000,
          remaining_micro_usd: 0,
          exhausted: true,
        }),
      },
      {
        models: [personalModel, freeDeploymentDefault],
        deploymentCredit: credit({ global_paused: true }),
      },
      {
        models: [personalModel, freeDeploymentDefault],
        deploymentCredit: credit({ suspended: true }),
      },
      { models: [personalModel, disabledDefault], deploymentCredit: null },
      { models: [personalModel, nonToolDefault], deploymentCredit: null },
    ];

    for (const scenario of cases) {
      const view = renderPanel({
        bot: botWithPersonal,
        users: spaceUsers(member("u2", "Grace")),
        models: scenario.models,
        deploymentCredit: scenario.deploymentCredit,
      });
      openShare(view);
      flush(() => fireEvent.click(shareAvatar("u2")));
      await waitFor(() =>
        expect(shareSheet().querySelector("[data-personal-model-note]")).toBeTruthy(),
      );
      expect(shareSheet().querySelector("[data-bot-share-use-default-model]")).toBeNull();
      const switchBtn = [...shareSheet().querySelectorAll<HTMLButtonElement>("button")].find(
        (btn) => btn.textContent?.trim() === t("bot.share.switchModel"),
      );
      expect(switchBtn).toBeTruthy();
      cleanup();
    }
  });

  it("keeps the Group response mode on the home, saving and rolling back independently", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    const group = () =>
      live.view.container.querySelector<HTMLElement>('fieldset[aria-label="Group response mode"]');
    expect(group()).toBeTruthy();
    const modes = () => Array.from(group()?.querySelectorAll<HTMLButtonElement>("button") ?? []);
    expect(modes()[0]?.getAttribute("aria-pressed")).toBe("true");

    live.refuseResponse(true);
    flush(() => fireEvent.click(modes()[1] as HTMLButtonElement));
    await waitFor(() => expect(live.responses).toEqual(["all"]));
    await waitFor(() => expect(modes()[1]?.getAttribute("aria-pressed")).toBe("false"));
    expect(modes()[0]?.getAttribute("aria-pressed")).toBe("true");
    expect(live.bot().response_mode ?? "mentions").toBe("mentions");

    live.refuseResponse(false);
    flush(() => fireEvent.click(modes()[1] as HTMLButtonElement));
    await waitFor(() => expect(live.bot().response_mode).toBe("all"));
    await waitFor(() => expect(modes()[1]?.getAttribute("aria-pressed")).toBe("true"));
    openShare(live.view);
    expect(shareSheet().querySelector('fieldset[aria-label="Group response mode"]')).toBeNull();
  });

  it("reflects a remote response_mode update received while away on Memory", async () => {
    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    const modes = () =>
      Array.from(
        live.view.container
          .querySelector<HTMLElement>('fieldset[aria-label="Group response mode"]')
          ?.querySelectorAll<HTMLButtonElement>("button") ?? [],
      );
    expect(modes()[0]?.getAttribute("aria-pressed")).toBe("true");

    const memoryTab =
      live.view.container.querySelector<HTMLButtonElement>('[data-bot-tab="memory"]');
    if (!memoryTab) throw new Error("no memory tab");
    flush(() => fireEvent.click(memoryTab));
    await waitFor(() => expect(panel(live.view).getAttribute("data-bot-section")).toBe("memory"));

    // A remote update arrives while BotInfoTab is unmounted.
    flush(() => live.setBot((known) => ({ ...known, response_mode: "all" })));

    const backBtn = live.view.container.querySelector<HTMLButtonElement>("[data-bot-back]");
    if (!backBtn) throw new Error("no back button");
    flush(() => fireEvent.click(backBtn));
    await waitFor(() => expect(panel(live.view).getAttribute("data-bot-section")).toBe("info"));

    expect(modes()[0]?.getAttribute("aria-pressed")).toBe("false");
    expect(modes()[1]?.getAttribute("aria-pressed")).toBe("true");
  });

  it("reflects authoritative response_mode after an in-flight write fails while away on Memory", async () => {
    const [bot] = createSignal<Bot>({ ...space.bot, response_mode: "all" });
    let finishWrite!: (saved: boolean) => void;
    const onResponseMode = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          finishWrite = resolve;
        }),
    );
    const view = renderPanel({ getBot: bot, onResponseMode });
    const modes = () =>
      Array.from(
        view.container
          .querySelector<HTMLElement>('fieldset[aria-label="Group response mode"]')
          ?.querySelectorAll<HTMLButtonElement>("button") ?? [],
      );
    expect(modes()[1]?.getAttribute("aria-pressed")).toBe("true");

    // Start switching to "mentions" optimistically, then leave the home tab
    // before the write fails.
    flush(() => fireEvent.click(modes()[0] as HTMLButtonElement));
    expect(onResponseMode).toHaveBeenCalledWith("mentions");
    expect(modes()[0]?.getAttribute("aria-pressed")).toBe("true");

    const memoryTab = view.container.querySelector<HTMLButtonElement>('[data-bot-tab="memory"]');
    if (!memoryTab) throw new Error("no memory tab");
    flush(() => fireEvent.click(memoryTab));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("memory"));

    finishWrite(false);
    await Promise.resolve();
    await Promise.resolve();
    expect(bot().response_mode).toBe("all");

    const backBtn = view.container.querySelector<HTMLButtonElement>("[data-bot-back]");
    if (!backBtn) throw new Error("no back button");
    flush(() => fireEvent.click(backBtn));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("info"));

    expect(modes()[0]?.getAttribute("aria-pressed")).toBe("false");
    expect(modes()[1]?.getAttribute("aria-pressed")).toBe("true");
  });

  it("offers both panes to a shared Space and only a copy to a personal Local Deployment", async () => {
    const [solo, setSolo] = createSignal(false);
    const live = renderLive({
      users: spaceUsers(member("u2", "Grace")),
      getSoloLocal: () => solo(),
      onShareAsTemplate: vi.fn(),
    });
    openShare(live.view);
    expect(shareSheet().querySelector("[data-bot-share-tabs]")).toBeTruthy();
    expect(shareSheet().querySelector('[data-bot-share-pane="use"]')).toBeTruthy();
    expect(shareSheet().querySelector('[data-bot-share-pane="copy"]')).toBeNull();
    expect(space.asked).not.toContain("bot_template_export");

    flush(() => fireEvent.click(shareMode("copy")));
    await waitFor(() =>
      expect(
        shareSheet().querySelector('[data-bot-share-pane="copy"]')?.hasAttribute("hidden"),
      ).toBe(false),
    );
    expect(shareSheet().querySelector('[data-bot-share-pane="use"]')).toBeNull();
    await waitFor(() => expect(space.asked).toContain("bot_template_export"));

    flush(() => fireEvent.click(shareMode("use")));
    await waitFor(() =>
      expect(shareSheet().querySelector('[data-bot-share-pane="use"]')).toBeTruthy(),
    );
    expect(shareSheet().querySelector('[data-bot-share-pane="copy"]')?.hasAttribute("hidden")).toBe(
      true,
    );

    // Multi → solo removes the access UI at once, with no reopen.
    setSolo(true);
    await waitFor(() => expect(shareSheet().querySelector("[data-bot-share-tabs]")).toBeNull());
    expect(shareSheet().querySelector('[data-bot-share-pane="use"]')).toBeNull();
    expect(shareSheet().querySelector('[data-bot-share-pane="copy"]')?.hasAttribute("hidden")).toBe(
      false,
    );

    // Solo → multi reveals the tabs again.
    setSolo(false);
    await waitFor(() => expect(shareSheet().querySelector("[data-bot-share-tabs]")).toBeTruthy());
  });

  it("opens the sheet from an old share link and returns focus from Escape and the directory", async () => {
    const deep = renderPanel({
      initialTab: "share",
      users: spaceUsers(member("u2", "Grace")),
    });
    expect(document.querySelector("[data-bot-share-sheet]")).toBeTruthy();
    expect(panel(deep).getAttribute("data-bot-section")).toBe("info");
    deep.unmount();

    // A phone section recorded before the sheet existed opens the same sheet.
    history.pushState({ view: "bots", bot: space.bot.id, nehaBotSection: "share" }, "");
    const remembered = renderPanel({
      mobile: true,
      users: spaceUsers(member("u2", "Grace")),
    });
    expect(document.querySelector("[data-bot-share-sheet]")).toBeTruthy();
    expect(panel(remembered).getAttribute("data-bot-section")).toBe("info");
    remembered.unmount();
    history.replaceState(null, "", "/");

    const live = renderLive({ users: spaceUsers(member("u2", "Grace")) });
    const trigger = shareButton(live.view);
    trigger.focus();
    openShare(live.view);
    expect(shareSheet().contains(document.activeElement)).toBe(true);

    openDirectory();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        shareSheet().querySelector('input[name="share_member_search"]'),
      ),
    );
    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() =>
      expect(shareSheet().querySelector("[data-bot-share-directory]")).toBeNull(),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(shareSheet().querySelector("[data-bot-share-find]")),
    );

    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("resets the sheet on a Bot change and closes it when ownership is lost", async () => {
    const live = renderLive({
      bot: { ...space.bot, access: { kind: "named", users: ["u2"] } },
      users: spaceUsers(member("u2", "Grace"), member("u3", "Linus")),
    });
    openShare(live.view);
    flush(() => fireEvent.click(shareAvatar("u3")));
    expect(shareSaveButton().disabled).toBe(false);

    live.setBot((known) => ({
      ...known,
      id: "b2",
      name: "Other",
      access: { kind: "owner_only" },
    }));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());

    openShare(live.view);
    expect(shareAvatar("u2").getAttribute("aria-pressed")).toBe("false");
    expect(shareSaveButton().disabled).toBe(true);

    live.setBot((known) => ({ ...known, owner: "u2" }));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeNull());
    expect(live.view.container.querySelector("[data-bot-share]")).toBeNull();
    expect(live.view.container.querySelector('[data-bot-tab="share"]')).toBeTruthy();
  });

  it("searches the directory by account id and never offers the owner or raw ids in an error", async () => {
    const live = renderLive({
      users: spaceUsers(member("u2", "Grace"), member("u4", "Grace"), member("u3", "Linus")),
    });
    openShare(live.view);
    openDirectory();
    expect(directory().querySelectorAll('input[name="share_user_u2"]')).toHaveLength(1);
    expect(directory().querySelector('input[name="share_user_u4"]')).toBeTruthy();
    expect(directory().querySelector('input[name="share_user_u1"]')).toBeNull();
    const search = shareSheet().querySelector<HTMLInputElement>(
      'input[name="share_member_search"]',
    );
    if (!search) throw new Error("no member search");
    flush(() => fireEvent.input(search, { target: { value: "lin" } }));
    await waitFor(() =>
      expect(directory().querySelector('input[name="share_user_u3"]')).toBeTruthy(),
    );
    expect(directory().querySelector('input[name="share_user_u2"]')).toBeNull();
    flush(() => fireEvent.input(search, { target: { value: "nobody" } }));
    await waitFor(() => expect(directory().textContent).toContain(t("bot.access.picker.noMatch")));
    expect(directory().querySelector('input[name="share_user_u3"]')).toBeNull();
    live.view.unmount();
  });
});

describe("the Bot's reading voice", () => {
  function voiceSelect(view: { container: HTMLElement }): HTMLSelectElement {
    const element = view.container.querySelector<HTMLSelectElement>('select[name="bot_voice"]');
    if (!element) throw new Error("no reading voice select");
    return element;
  }
  function voiceOption(
    providerId: string,
    modelId: string,
    api: "openai" | "cartesia",
  ): VoiceModelOption {
    return {
      provider_id: providerId,
      provider_name: providerId === "p-cartesia" ? "Cartesia" : "OpenAI",
      provider_scope: "space",
      model_id: modelId,
      model: modelId,
      display_name: modelId,
      api,
    };
  }

  function cartesiaVoiceConfig(): VoiceConfig {
    const cartesia = voiceOption("p-cartesia", "sonic-3.6-2026-08-27", "cartesia");
    return {
      available: true,
      auto: null,
      models: [],
      tts: { available: true, auto: cartesia, models: [cartesia] },
    };
  }

  function mixedVoiceConfig(): VoiceConfig {
    const cartesia = voiceOption("p-cartesia", "sonic-3.6-2026-08-27", "cartesia");
    const openai = voiceOption("p-openai", "tts-1", "openai");
    return {
      available: true,
      auto: null,
      models: [],
      tts: { available: true, auto: cartesia, models: [openai, cartesia] },
    };
  }

  it("offers Cartesia's curated voices and custom id when the TTS API is Cartesia", () => {
    const view = renderPanel({ voiceConfig: cartesiaVoiceConfig() });
    const select = voiceSelect(view);
    expect(select.value).toBe(CARTESIA_DEFAULT_VOICE);
    expect(Array.from(select.options).map((option) => option.value)).toEqual([
      ...CARTESIA_VOICES.map((voice) => voice.id),
      "__custom__",
    ]);
    expect(Array.from(select.options).map((option) => option.textContent)).toEqual([
      "Skylar (default)",
      "Daniel",
      "Jacqueline",
      "Gemma",
      "Archie",
      t("bot.settings.voice.custom"),
    ]);
    expect(select.textContent).not.toContain("alloy");

    flush(() => fireEvent.change(select, { target: { value: CARTESIA_VOICES[1]?.id } }));
    expect(botVoiceChoice(space.bot.id)).toBe(CARTESIA_VOICES[1]?.id);
    expect(JSON.parse(localStorage.getItem("neha.voice.speech.botVoice") ?? "null")).toEqual({
      [space.bot.id]: CARTESIA_VOICES[1]?.id,
    });

    flush(() => fireEvent.change(select, { target: { value: "__custom__" } }));
    const input = view.container.querySelector<HTMLInputElement>('input[name="bot_voice_custom"]');
    expect(input?.value).toBe(CARTESIA_VOICES[1]?.id);
    flush(() =>
      fireEvent.input(input as HTMLInputElement, {
        target: { value: "11111111-2222-3333-4444-555555555555" },
      }),
    );
    expect(botVoiceChoice(space.bot.id)).toBe("11111111-2222-3333-4444-555555555555");
    expect(voiceSelect(view).value).toBe("__custom__");
  });

  it("keeps OpenAI's voice list when the selected TTS Model speaks OpenAI", () => {
    setSpeechVoiceChoice({ providerId: "p-openai", modelId: "tts-1" });
    setBotVoiceChoice(space.bot.id, "nova");
    const view = renderPanel({ voiceConfig: mixedVoiceConfig() });
    const select = voiceSelect(view);
    expect(select.value).toBe("nova");
    expect(Array.from(select.options).map((option) => option.value)).toEqual([
      "",
      ...SPEECH_VOICES,
      "__custom__",
    ]);
    expect(select.textContent).not.toContain("Skylar");
  });

  it("falls back to Cartesia's default and clears a legacy OpenAI voice", async () => {
    setBotVoiceChoice(space.bot.id, "alloy");
    const view = renderPanel({ voiceConfig: cartesiaVoiceConfig() });
    const select = voiceSelect(view);
    expect(select.value).toBe(CARTESIA_DEFAULT_VOICE);
    expect(Array.from(select.options).map((option) => option.value)).not.toContain("alloy");
    await waitFor(() => expect(botVoiceChoice(space.bot.id)).toBeNull());
  });

  it("loads the shared speech Models when the panel owns the read", async () => {
    setBotVoiceChoice(space.bot.id, "alloy");
    const fetch = vi.spyOn(api, "voiceConfig").mockResolvedValue(cartesiaVoiceConfig());
    const view = renderPanel({ voiceSpeech: true });
    await waitFor(() => expect(voiceSelect(view).value).toBe(CARTESIA_DEFAULT_VOICE));
    expect(Array.from(voiceSelect(view).options).map((option) => option.value)).not.toContain(
      "alloy",
    );
    expect(fetch).toHaveBeenCalledOnce();
    await waitFor(() => expect(botVoiceChoice(space.bot.id)).toBeNull());
  });

  it("renders the Cartesia default voice copy in Chinese", () => {
    setLocale("zh-CN");
    const view = renderPanel({ voiceConfig: cartesiaVoiceConfig() });
    const select = voiceSelect(view);
    expect(Array.from(select.options).map((option) => option.textContent)).toEqual([
      "Skylar（默认）",
      "Daniel",
      "Jacqueline",
      "Gemma",
      "Archie",
      t("bot.settings.voice.custom"),
    ]);
  });

  it("offers the default voice and the shared voices, saved on this device", () => {
    const view = renderPanel();
    const row = view.container.querySelector<HTMLElement>('[data-bot-row="voice"]');
    expect(row?.textContent).toContain(t("bot.settings.voice"));
    // The voice appears once, with no visible note: the row itself says it.
    expect(view.container.querySelector("[data-bot-voice-note]")).toBeNull();
    const select = voiceSelect(view);
    expect(select.value).toBe("");
    expect(Array.from(select.options).map((option) => option.value)).toEqual([
      "",
      ...SPEECH_VOICES,
      "__custom__",
    ]);
    expect(Array.from(select.options).map((option) => option.textContent)).toEqual([
      t("bot.settings.voice.default"),
      ...SPEECH_VOICES,
      t("bot.settings.voice.custom"),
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

  it("lets another member choose the voice on this device", () => {
    setBotVoiceChoice(space.bot.id, "echo");
    const view = renderPanel({ bot: { ...space.bot, owner: "u2" } });
    const select = voiceSelect(view);
    expect(select.value).toBe("echo");

    flush(() => fireEvent.change(select, { target: { value: "nova" } }));
    expect(botVoiceChoice(space.bot.id)).toBe("nova");
    expect(JSON.parse(localStorage.getItem("neha.voice.speech.botVoice") ?? "null")).toEqual({
      [space.bot.id]: "nova",
    });

    flush(() => fireEvent.change(select, { target: { value: "__custom__" } }));
    const input = view.container.querySelector<HTMLInputElement>('input[name="bot_voice_custom"]');
    expect(input).not.toBeNull();
    flush(() => fireEvent.input(input as HTMLInputElement, { target: { value: "longxiaochun" } }));
    expect(botVoiceChoice(space.bot.id)).toBe("longxiaochun");
    expect(voiceSelect(view).value).toBe("__custom__");
    view.unmount();

    // The model stays the owner's field even though the voice is local.
    const model = renderPanel({ bot: { ...space.bot, owner: "u2" } });
    expect(model.container.querySelector('[data-bot-row="model"] select')).toBeNull();
    model.unmount();
  });
});

describe("the identity editor and the profile's one-time request", () => {
  it("opens the name and description together from the pencil and focuses the name", async () => {
    const view = renderPanel();
    expect(view.container.querySelector("[data-bot-identity-fields]")).toBeNull();
    expect(view.container.querySelector(".bot-settings__name-text")?.textContent).toBe("Scout");
    expect(view.container.querySelector("[data-bot-description]")).toBeNull();

    flush(() =>
      fireEvent.click(
        view.container.querySelector("[data-bot-identity-edit]") as HTMLButtonElement,
      ),
    );
    await waitFor(() => expect(document.activeElement).toBe(field(view, "bot_name")));
    const toggle = view.container.querySelector<HTMLButtonElement>("[data-bot-identity-edit]");
    expect(toggle?.getAttribute("aria-expanded")).toBe("true");
    expect(toggle?.getAttribute("aria-label")).toBe(t("bot.settings.identity.done"));
    expect(field(view, "bot_description")).toBeTruthy();

    // Each field saves only its own change, and the description may be cleared.
    const rename = vi.fn(async () => true);
    const describe = vi.fn(async () => true);
    const saving = renderPanel({ onRename: rename, onDescription: describe });
    flush(() =>
      fireEvent.click(
        saving.container.querySelector("[data-bot-identity-edit]") as HTMLButtonElement,
      ),
    );
    type(saving, "bot_name", "Nova");
    leave(saving, "bot_name");
    await waitFor(() => expect(rename).toHaveBeenCalledWith("Nova"));
    expect(describe).not.toHaveBeenCalled();
    await waitFor(() => expect(field(saving, "bot_description").disabled).toBe(false));
    type(saving, "bot_description", "Drafts launch notes.");
    leave(saving, "bot_description");
    await waitFor(() => expect(describe).toHaveBeenCalledWith("Drafts launch notes."));
  });

  it("runs a profile request once, on the Bot it names, and opens the picture chooser", async () => {
    const handled = vi.fn();
    const identity = renderPanel({
      intent: { bot: space.bot.id, kind: "identity" },
      onIntentHandled: handled,
    });
    await waitFor(() =>
      expect(identity.container.querySelector("[data-bot-identity-fields]")).toBeTruthy(),
    );
    expect(handled).toHaveBeenCalledTimes(1);
    identity.unmount();

    const _picture = renderPanel({
      intent: { bot: space.bot.id, kind: "picture" },
      onIntentHandled: vi.fn(),
    });
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
  });

  it("drops a request for another Bot instead of editing whatever opened", () => {
    const handled = vi.fn();
    const view = renderPanel({
      intent: { bot: "b2", kind: "identity" },
      onIntentHandled: handled,
    });
    expect(view.container.querySelector("[data-bot-identity-fields]")).toBeNull();
    expect(handled).toHaveBeenCalled();
  });

  it("opens the existing instructions editor in place from its own row", async () => {
    space.bot.instructions = "Keep answers brief.";
    const view = renderPanel();
    expect(view.container.querySelector('[name="bot_instructions"]')).toBeNull();
    openInstructions(view);
    await waitFor(() => expect(document.activeElement).toBe(field(view, "bot_instructions")));
    expect((field(view, "bot_instructions") as HTMLTextAreaElement).value).toBe(
      "Keep answers brief.",
    );
  });
});

describe("the Bot settings home in Chinese", () => {
  it("names the Bot inside the notification row instead of a fixed word", async () => {
    flush(() => setLocale("zh-CN"));
    try {
      const view = renderPanel({ bot: { ...space.bot, name: "小明" } });
      const row = view.container
        .querySelector<HTMLElement>('[name="bot_notifications"]')
        ?.closest(".bot-settings__row");
      expect(row?.textContent).toContain(t("bot.settings.notifications", { name: "小明" }));
      expect(row?.textContent).toContain("小明");
      // The voice row keeps the one label and no visible note.
      const voice = view.container.querySelector<HTMLElement>('[data-bot-row="voice"]');
      expect(voice?.textContent).toContain("语音");
      expect(voice?.querySelector("[data-bot-voice-note]")).toBeNull();
    } finally {
      flush(() => setLocale("en-US"));
    }
  });
});

describe("the settings home's reading order", () => {
  it("reads identity, then the everyday settings, then what reaches the Bot, then Tools", () => {
    const view = renderPanel({ bot: { ...space.bot, description: "Compares prices." } });
    const text = (selector: string) =>
      view.container.querySelector<HTMLElement>(selector)?.textContent ?? "";
    const marks = [
      "[data-bot-identity]",
      "[data-bot-description]",
      "[data-bot-instructions]",
      '[data-bot-tab="memory"]',
      '[data-bot-tab="automations"]',
      '[data-bot-row="model"]',
      '[data-bot-row="voice"]',
      '[name="bot_notifications"]',
      '[data-bot-row="response"]',
      "[data-bot-advanced]",
      '[data-bot-tab="activity"]',
    ];
    const found = marks.map((selector) => {
      const node = view.container.querySelector(selector);
      if (!node) throw new Error(`no ${selector} on the settings home`);
      return { selector, node };
    });
    for (let index = 1; index < found.length; index += 1) {
      const previous = found[index - 1];
      const current = found[index];
      if (!previous || !current) continue;
      expect(
        previous.node.compareDocumentPosition(current.node) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBe(Node.DOCUMENT_POSITION_FOLLOWING);
    }
    // The Model and Voice share one card; the channels, notifications, and
    // Group replies share the next; Tools and Usage share the last.
    expect(text('[data-bot-row="voice"]')).toContain(t("bot.settings.voice"));
    expect(
      view.container.querySelector('[data-bot-row="voice"]')?.closest(".bot-settings__group"),
    ).toBe(view.container.querySelector('[data-bot-row="model"]')?.closest(".bot-settings__group"));
  });
});

describe("a profile request that arrives with the Bot's own read", () => {
  // The settings panel mounts before its read lands: bot is null first, and the
  // same flush that delivers the Bot also delivers the request. The request
  // must win over the reset that same read runs, or the editor it asked for is
  // folded straight back up.
  function mounting(
    shownBot: Bot | null,
    intent: { bot: string; kind: "identity" | "picture" | "instructions" },
  ) {
    const [bot, setBot] = createSignal<Bot | null>(shownBot);
    const handled = vi.fn();
    const view = renderPanel({
      getBot: () => bot() as Bot,
      bot: shownBot ?? undefined,
      intent,
      onIntentHandled: handled,
    });
    return { view, setBot, handled };
  }

  it("opens the identity editor and focuses the name when the read lands with the request", async () => {
    const { view, setBot, handled } = mounting(null, {
      bot: space.bot.id,
      kind: "identity",
    });
    expect(view.container.querySelector("[data-bot-identity-fields]")).toBeNull();

    // The read lands: the Bot arrives and the reset for it runs in this flush.
    flush(() => setBot(space.bot));
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-identity-fields]")).toBeTruthy(),
    );
    expect(
      view.container.querySelector("[data-bot-identity-edit]")?.getAttribute("aria-expanded"),
    ).toBe("true");
    // The focus lands in a microtask after the render, so wait for it rather
    // than reading the document at whichever moment the scheduler allows.
    await waitFor(() => expect(document.activeElement).toBe(field(view, "bot_name")));
    expect(handled).toHaveBeenCalledTimes(1);
  });

  it("opens the picture chooser when the read lands with a picture request", async () => {
    const { setBot } = mounting(null, { bot: space.bot.id, kind: "picture" });
    flush(() => setBot(space.bot));
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
  });

  it("opens the instructions editor when the read lands with an instructions request", async () => {
    space.bot.instructions = "Keep answers brief.";
    const { view, setBot } = mounting(null, {
      bot: space.bot.id,
      kind: "instructions",
    });
    flush(() => setBot(space.bot));
    await waitFor(() =>
      expect(view.container.querySelector('[name="bot_instructions"]')).toBeTruthy(),
    );
    await waitFor(() => expect(document.activeElement).toBe(field(view, "bot_instructions")));
  });

  it("reads as words again when the reader reopens the settings with no request", async () => {
    const { view, setBot, handled } = mounting(null, {
      bot: space.bot.id,
      kind: "identity",
    });
    flush(() => setBot(space.bot));
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-identity-fields]")).toBeTruthy(),
    );
    // The request is spent once, so a fresh page with no request opens folded.
    expect(handled).toHaveBeenCalledTimes(1);
    view.unmount();
    cleanup();
    const reopened = renderPanel({ intent: null });
    expect(reopened.container.querySelector("[data-bot-identity-fields]")).toBeNull();
    expect(reopened.container.querySelector(".bot-settings__name-text")?.textContent).toBe("Scout");
  });

  it("syncs external description updates, clears description errors on Escape, and respects IME composition", async () => {
    const [bot, setBot] = createSignal<Bot>({ ...space.bot, description: "Old notes" });
    const onDescription = vi.fn(async () => false);
    const view = renderPanel({ getBot: bot, onDescription });

    // An external update arrives before the owner edits the description.
    flush(() => setBot({ ...space.bot, description: "Fresh notes" }));
    openIdentity(view);
    const desc = field(view, "bot_description") as HTMLInputElement;
    expect(desc.value).toBe("Fresh notes");
    // Blurring the untouched synced field writes nothing over the newer value.
    flush(() => fireEvent.blur(desc));
    expect(onDescription).not.toHaveBeenCalled();

    // IME composition keys do not prematurely blur or revert.
    flush(() => fireEvent.input(desc, { target: { value: "Draft notes" } }));
    const imeEnter = new KeyboardEvent("keydown", { key: "Enter", cancelable: true });
    Object.defineProperty(imeEnter, "isComposing", { value: true });
    desc.dispatchEvent(imeEnter);
    expect(imeEnter.defaultPrevented).toBe(false);
    expect(desc.value).toBe("Draft notes");

    // A refused save keeps the draft and shows an inline error; Escape reverts
    // and clears that error.
    flush(() => fireEvent.blur(desc));
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-description-error]")).toBeTruthy(),
    );
    expect(desc.value).toBe("Draft notes");
    flush(() => fireEvent.keyDown(desc, { key: "Escape" }));
    expect(desc.value).toBe("Fresh notes");
    expect(view.container.querySelector("[data-bot-description-error]")).toBeNull();
  });

  it("reads changing values through its grouped ports without remounting the panel", () => {
    const [bot, setBot] = createSignal<Bot>({ ...space.bot, name: "Scout" });
    const [busy, setBusy] = createSignal(false);
    const [muted, setMuted] = createSignal(false);
    const view = renderPanel({ getBot: bot, getBusy: busy, notificationMuted: () => muted() });
    const root = panel(view);
    openIdentity(view);
    expect(field(view, "bot_name").value).toBe("Scout");
    const scope = within(view.container);
    const bell = () =>
      scope.getByRole("switch", {
        name: t("notify.bot.switch", { name: bot().name }),
      }) as HTMLInputElement;
    expect(bell().checked).toBe(true);

    flush(() => setBot({ ...bot(), name: "Scout Updated" }));
    expect(field(view, "bot_name").value).toBe("Scout Updated");
    expect(bell().checked).toBe(true);

    flush(() => setBusy(true));
    expect(field(view, "bot_name").disabled).toBe(true);
    flush(() => setBusy(false));
    flush(() => setMuted(true));
    expect(bell().checked).toBe(false);
    expect(panel(view)).toBe(root);
  });

  it("keeps Share and picture clicks alive while an inline save marks the panel busy", async () => {
    const [busy, setBusy] = createSignal(false);
    let resolveRename!: (saved: boolean) => void;
    const onRename = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          setBusy(true);
          resolveRename = (saved) => {
            setBusy(false);
            resolve(saved);
          };
        }),
    );
    const view = renderPanel({ getBusy: busy, onRename });
    const pictureBtn = view.container.querySelector<HTMLButtonElement>("[data-bot-picture]");
    expect(pictureBtn?.classList.contains("bot-settings__avatar-button--editing")).toBe(false);

    openIdentity(view);
    expect(pictureBtn?.classList.contains("bot-settings__avatar-button--editing")).toBe(true);

    const name = field(view, "bot_name") as HTMLInputElement;
    flush(() => fireEvent.input(name, { target: { value: "Scout Two" } }));
    flush(() => fireEvent.blur(name));
    expect(onRename).toHaveBeenCalledWith("Scout Two");

    // Inline save toggled busy, yet Share stays clickable and waits in afterSave.
    const share = shareButton(view);
    expect(share.disabled).toBe(false);
    flush(() => fireEvent.click(share));
    expect(document.querySelector(".dialog")).toBeNull();

    resolveRename(true);
    await waitFor(() => expect(document.querySelector(".dialog")).toBeTruthy());
  });

  it("resets a Bot notification mute error and ignores an in-flight failure from the previous Bot", async () => {
    const second: Bot = { ...space.bot, id: "b-other", name: "Nova" };
    const [current, setCurrent] = createSignal<Bot>(space.bot);
    const [muted, setMuted] = createSignal(false);
    let finishFirst!: (saved: boolean) => void;
    const view = renderPanel({
      getBot: current,
      notificationMuted: muted,
      onNotificationMute: (next) =>
        new Promise<boolean>((resolve) => {
          setMuted(next);
          finishFirst = (saved) => {
            if (!saved) setMuted(!next);
            resolve(saved);
          };
        }),
    });
    const toggle = field(view, "bot_notifications");
    flush(() => fireEvent.click(toggle));

    // Switch Bots while Bot A's mute write is still pending, then fail Bot A.
    flush(() => setCurrent(second));
    finishFirst(false);
    await Promise.resolve();
    await Promise.resolve();
    expect(view.container.querySelector('[role="alert"]')).toBeNull();

    // A failure on Bot B itself still shows an alert, and clears on switching back.
    flush(() => fireEvent.click(field(view, "bot_notifications")));
    finishFirst(false);
    await waitFor(() =>
      expect(view.container.querySelector('[role="alert"]')?.textContent).toBeTruthy(),
    );
    flush(() => setCurrent(space.bot));
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeNull());
  });

  it("hides the temporary chat link section unless both public pages and the Space lab flag are enabled", async () => {
    const view = renderPanel({
      bot: space.otherBot,
      publicPagesEnabled: true,
      tempChatEnabled: false,
    });
    flush(() => fireEvent.click(shareButton(view)));
    await waitFor(() => expect(document.querySelector("[data-bot-share-sheet]")).toBeTruthy());
    expect(document.querySelector("[data-bot-share-temp-link]")).toBeNull();
  });

  it("creates, displays, and revokes a 24-hour temporary chat link inside BotShare", async () => {
    const view = renderPanel({
      bot: space.otherBot,
      publicPagesEnabled: true,
      tempChatEnabled: true,
    });
    flush(() => fireEvent.click(shareButton(view)));
    const createBtn = await waitFor(() => {
      const btn = document.querySelector<HTMLButtonElement>("[data-bot-share-temp-link-create]");
      expect(btn).toBeTruthy();
      expect(btn?.disabled).toBe(false);
      return btn!;
    });

    flush(() => fireEvent.click(createBtn));
    await waitFor(() => {
      const active = document.querySelector("[data-bot-share-temp-link-active]");
      expect(active).toBeTruthy();
      expect(active?.textContent).toContain("https://pages.example/c/temp-chat-1");
    });

    // Arm inline revoke confirmation and confirm.
    const revokeBtn = within(
      document.querySelector<HTMLElement>("[data-bot-share-temp-link-active]")!,
    ).getByRole("button", { name: t("bot.share.tempLink.revoke") });
    flush(() => fireEvent.click(revokeBtn));
    const confirmBtn = await waitFor(() =>
      within(document.querySelector<HTMLElement>("[data-bot-share-temp-link-active]")!).getByRole(
        "button",
        { name: t("bot.share.tempLink.revokeConfirmAction") },
      ),
    );
    flush(() => fireEvent.click(confirmBtn));

    await waitFor(() => {
      expect(document.querySelector("[data-bot-share-temp-link-active]")).toBeNull();
      expect(document.querySelector("[data-bot-share-temp-link-create]")).toBeTruthy();
    });
  });
});
