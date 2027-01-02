import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  For,
  Loading,
  Match,
  onCleanup,
  onSettled,
  Show,
  Switch,
  untrack,
} from "solid-js";
import { BotAvatar, BotPictureDialog } from "@/entities/bot";
import type { Bot, BotAccess, ChannelSummary, ThinkingLevel } from "@/shared/api";
import { api } from "@/shared/http";
import { t } from "@/shared/i18n";
import { effectiveChannelStatus } from "@/shared/lib/domain";
import { openShortcutLayer } from "@/shared/lib/interaction";
import { type BoundedHistoryBackHandle, stepHistoryBackBounded } from "@/shared/lib/navigation";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import Avatar from "@/shared/ui/Avatar";
import Banner from "@/shared/ui/Banner";
import Row from "@/shared/ui/DetailRow";
import EmptyState from "@/shared/ui/EmptyState";
import FaultBoundary from "@/shared/ui/FaultBoundary";
import Icon from "@/shared/ui/Icon";
import PageHeader from "@/shared/ui/PageHeader";
import { accepted, type Draft, draftOf, inUse, nearestLevel } from "../model/botPanel";
import type { BotPanelEntry, BotPanelIntent } from "../model/panels";
import BotAutomations from "./BotAutomations";
import ActivityTab from "./botPanel/ActivityTab";
import BotInfoTab from "./botPanel/BotInfoTab";
import BotShare from "./botPanel/BotShare";
import BotToolsTab from "./botPanel/BotToolsTab";
import ComputerTab, { moveTargets } from "./botPanel/ComputerTab";
import type { BotPanelPorts } from "./botPanel/ports";
import RulesTab from "./botPanel/RulesTab";
import "./BotPanel.css";

// One page of the Bot's settings. `info` is the settings home: identity,
// working instructions, and the links to everything else. A detail page states
// one thing the owner changes, with Back returning to the home.
const SECTIONS = [
  "info",
  "memory",
  "share",
  "computer",
  "tools",
  "activity",
  "rules",
  "automations",
] as const;
type Section = (typeof SECTIONS)[number];

// The sections the home folds behind Advanced settings, and the entry a caller
// may deep-link to. `info` is the home; `activity` is the usage and runs page.
export type { BotPanelEntry, BotPanelIntent };

const ADVANCED = new Set<Section>(["computer", "tools", "rules"]);

// The page a deep link names, keeping the home for an entry the Space cannot
// show (an older Space has no Automations to link to).
function entrySection(
  entry: BotPanelEntry | "share" | undefined,
  automationSupported: boolean,
  soloLocal: boolean,
  primary: boolean,
  owner: boolean,
): Section {
  const requested = entry ?? "info";
  if (requested === "automations" && !automationSupported) return "info";
  // The owner's access editor is the Share sheet, so only a reader who is not
  // the owner still reaches the old read-only page by a deep link. A personal
  // Local Deployment hides it and the Primary Bot is always the owner's own.
  if (requested === "share" && (soloLocal || primary || owner)) return "info";
  return requested;
}

function channelName(kind: ChannelSummary["kind"]): string {
  if (kind === "weixin") return t("bot.settings.channels.weixin");
  if (kind === "telegram") return t("bot.settings.channels.telegram");
  return "";
}

function channelStateLabel(status: ChannelSummary["status"], channels: string): string {
  const named = channels === "" ? "" : ` · ${channels}`;
  switch (status) {
    case "reauth_required":
      return `${t("settings.channels.state.reauth")}${named}`;
    case "paused":
      return `${t("settings.channels.state.paused")}${named}`;
    case "disabled":
      return `${t("settings.channels.state.disabled")}${named}`;
    default:
      return t("bot.settings.channels.connected", { channels });
  }
}

export default function BotPanel(props: BotPanelPorts) {
  // The panel opens on what the Space says about this Bot. Reading it untracked
  // marks it a one-time snapshot: the effect below is what follows the Bot.
  const [draft, setDraft] = createSignal(untrack(() => draftOf(props.bot.bot())));
  // Only a settings entry for this Bot can restore a nested page. The shell
  // keeps the underlying Chat and the Bot step; this page owns the drill-down.
  function recordedSection(): Section | undefined {
    const known = props.bot.bot();
    if (!props.workspace.mobile() || !known) return undefined;
    const state = history.state;
    if (state?.view !== "bots" || state.bot !== known.id) return undefined;
    const saved = SECTIONS.find((page) => page === state.nehaBotSection);
    if (saved === "rules" && known.owner !== props.workspace.account().id) return "info";
    if (saved === "automations" && !props.bot.standing().supported) return "info";
    if (saved === "share") {
      // The owner's old share link now opens the Share sheet; a reader who is
      // not the owner still has the read-only access page.
      if (known.owner === props.workspace.account().id) return "info";
      if (props.workspace.soloLocal() || known.primary === true) return "info";
    }
    return saved;
  }
  const isOwnerOf = (bot: Bot | null): boolean =>
    bot !== null && bot.owner === props.workspace.account().id;
  const entry = () =>
    recordedSection() ??
    entrySection(
      props.nav.initialTab(),
      props.bot.standing().supported,
      props.workspace.soloLocal() === true,
      props.bot.bot()?.primary === true,
      isOwnerOf(props.bot.bot()),
    );
  const entryValue = createMemo(entry);
  const [section, setSection] = createSignal<Section>(untrack(entryValue));
  const [activityDrill, setActivityDrill] = createSignal(false);
  createEffect(
    () => section(),
    (current) => {
      if (current !== "activity") setActivityDrill(false);
    },
  );
  // The Share sheet is the owner's one entry for access and copies. An old
  // share link (the panel entry or a recorded phone section) opens it directly
  // instead of the retired access page.
  const shareDeepLink = untrack(() => {
    const bot = props.bot.bot();
    if (bot === null || bot.owner !== props.workspace.account().id || bot.primary === true)
      return false;
    if (props.workspace.soloLocal() && props.nav.shareAsTemplate === undefined) return false;
    const recorded =
      props.workspace.mobile() === true &&
      history.state?.view === "bots" &&
      history.state.bot === bot.id &&
      history.state.nehaBotSection === "share";
    return props.nav.initialTab() === "share" || recorded;
  });
  const [shareOpen, setShareOpen] = createSignal(shareDeepLink);
  function closeShare() {
    setShareOpen(false);
    if (
      props.workspace.mobile() &&
      history.state?.view === "bots" &&
      history.state.bot === props.bot.bot()?.id &&
      history.state.nehaBotSection === "share"
    ) {
      history.replaceState({ ...history.state, nehaBotSection: "info" }, "");
    }
  }
  // The access page is unreachable in a personal Local Deployment and for the
  // Primary Bot, and only a reader who is not the owner reaches it at all,
  // including a section the panel was already showing when those changed.
  createEffect(
    () =>
      [
        props.workspace.soloLocal(),
        props.bot.bot()?.primary === true,
        isOwnerOf(props.bot.bot()),
        section(),
      ] as const,
    ([soloLocal, primary, owner, page]) => {
      if ((soloLocal || primary || owner) && page === "share") setSection("info");
    },
  );
  // A Bot that loses the owner's seat, becomes Primary, turns into a personal
  // Local Deployment with no copy to send, or leaves the panel closes the
  // Share sheet so a stale draft can never outlive the rights that opened it.
  createEffect(
    () => {
      if (!shareOpen()) return null;
      return {
        open: true,
        present: props.bot.bot() !== null,
        owner: isOwnerOf(props.bot.bot()),
        primary: props.bot.bot()?.primary === true,
        soloNoCopy: props.workspace.soloLocal() === true && props.nav.shareAsTemplate === undefined,
      };
    },
    (state) => {
      if (state === null) return;
      if (!state.present || !state.owner || state.primary || state.soloNoCopy) {
        setShareOpen(false);
      }
    },
  );
  // Advanced settings start folded, so the home stays the short page the
  // everyday owner needs; opening another Bot folds them again.
  const [advanced, setAdvanced] = createSignal(false);
  // The identity rows read as words until the owner asks to change them: one
  // pencil expands the name and the description together, and one press folds
  // them again after the write in flight settles.
  const [identityOpen, setIdentityOpen] = createSignal(false);
  // The working instructions are a row of their own that opens in place; the
  // editor inside is the same one the page always had.
  const [instructionsOpen, setInstructionsOpen] = createSignal(false);
  const [editingPicture, setEditingPicture] = createSignal(false);
  // Whether an external channel posts to this Bot. A quiet read follows the
  // home, which is the only place the rows show.
  const [channelState, setChannelState] = createSignal<ChannelSummary | null>(null);
  const [connectedChannels, setConnectedChannels] = createSignal<ChannelSummary[]>([]);
  let channelCheck = 0;
  onCleanup(() => {
    channelCheck += 1;
  });
  createEffect(
    () => ({
      page: section(),
      bot: props.bot.bot()?.id,
      primary: props.bot.bot()?.primary === true,
      settingsOpen: props.workspace.settingsOpen() === true,
      enabled: props.workspace.channelsEnabled() === true,
      canOpen: props.nav.openChannels !== undefined,
    }),
    ({ page, bot, primary, settingsOpen, enabled, canOpen }) => {
      channelCheck += 1;
      const check = channelCheck;
      setChannelState(null);
      setConnectedChannels([]);
      // The row needs the shell's route to Settings; a panel mounted without
      // that route shows no dead link and asks the Space for nothing.
      if (page !== "info" || settingsOpen || bot === undefined || !enabled || !canOpen) {
        return;
      }
      void api
        .channels()
        .then((answer) => {
          if (check !== channelCheck) return;
          const matching = answer.enabled
            ? answer.channels.filter(
                (channel) =>
                  channel.connected &&
                  (channel.target_bot_id === bot || (primary && channel.target_follows_primary)),
              )
            : [];
          const attention = matching.find((channel) => {
            const status = effectiveChannelStatus(channel);
            return status === "reauth_required" || status === "paused";
          });
          setChannelState(attention ?? matching[0] ?? null);
          setConnectedChannels(matching);
        })
        .catch(() => {
          if (check === channelCheck) {
            setChannelState(null);
            setConnectedChannels([]);
          }
        });
    },
  );
  const channelRowVisible = () =>
    props.workspace.channelsEnabled() === true &&
    props.nav.openChannels !== undefined &&
    (props.bot.bot()?.primary === true || channelState() !== null);
  const channelRowText = () => {
    const current = channelState();
    if (current === null) return t("bot.settings.channels.connect");
    const status = effectiveChannelStatus(current);
    const names =
      status === "active"
        ? (["weixin", "telegram"] as const)
            .filter((kind) => connectedChannels().some((channel) => channel.kind === kind))
            .map(channelName)
            .join(" · ")
        : "";
    return channelStateLabel(status, names || channelName(current.kind));
  };
  // The reading voice is a device preference, not a Bot field: any reader's
  // choice stays in this browser and never travels through bot_update. Which
  // list it offers follows the selected TTS Model's API from the Space rather
  // than guessing from Model names.
  const [saving, setSaving] = createSignal<Promise<boolean> | null>(null);
  const editingBusy = () => props.bot.busy() || saving() !== null;
  // External busy states (moving, resetting, deleting) disable secondary
  // controls, whereas an in-flight inline field save lets a click on Share or
  // the picture wait in `afterSave` instead of swallowing the click on blur.
  const externalBusy = () => props.bot.busy() && saving() === null;
  // Another Bot was opened, so the panel starts from what the Space says. Only
  // the Bot's own id moves the draft and the page: a Bot the Space read again
  // keeps what the User has typed since.
  let shown = untrack(() => props.bot.bot()?.id ?? null);
  let pendingBack: BoundedHistoryBackHandle | null = null;
  function cancelPendingBack() {
    pendingBack?.cancel();
    pendingBack = null;
  }
  onCleanup(cancelPendingBack);
  // The one profile request this page already honoured, by identity. The same
  // request never reopens an editor the reader closed; a reset for a fresh Bot
  // forgets it, so that Bot's own request can still land.
  let honouredProfileRequest: object | null = null;
  createTrackedEffect(() => {
    const id = props.bot.bot()?.id ?? null;
    if (id === shown) return;
    shown = id;
    cancelPendingBack();
    setSaving(null);
    setShareOpen(false);
    setDraft(draftOf(props.bot.bot()));
    setSection(untrack(entryValue));
    setAdvanced(false);
    setIdentityOpen(false);
    setInstructionsOpen(false);
    setEditingPicture(false);
    honouredProfileRequest = null;
    // The page has just reset for this Bot, so a profile request that names it
    // is applied here, in the same run: an effect that fired earlier in the
    // same flush would be undone by this reset. The request is read untracked,
    // so spending it never re-runs this reset.
    untrack(applyProfileRequest);
  });

  // A profile entry's one-time request, applied only where it belongs: the
  // Bot it names, while the reader owns it, on the settings home. A request for
  // another Bot, or one the reader no longer owns, is spent instead of being
  // carried to whichever Bot opens next.
  function applyProfileRequest(): void {
    const request = props.nav.intent() ?? null;
    const bot = props.bot.bot();
    // The page has read no Bot yet: the request waits for that same read.
    if (request === null || bot === null) return;
    // A read for a Bot this page has not reset for yet: the reset runs at the
    // end of its own branch and applies the request there, so applying it now
    // would be undone by that reset in the same flush.
    if (bot.id !== shown) return;
    if (honouredProfileRequest === request) return;
    const ready =
      bot.id === request.bot && bot.owner === props.workspace.account().id && section() === "info";
    if (!ready) {
      props.nav.onIntentHandled?.();
      return;
    }
    honouredProfileRequest = request;
    props.nav.onIntentHandled?.();
    if (request.kind === "picture") {
      setEditingPicture(true);
      return;
    }
    if (request.kind === "instructions") {
      setInstructionsOpen(true);
      queueMicrotask(() =>
        root?.querySelector<HTMLTextAreaElement>(".bot-settings__instructions")?.focus(),
      );
      return;
    }
    setIdentityOpen(true);
    queueMicrotask(() => {
      const input = root?.querySelector<HTMLInputElement>(".bot-settings__name");
      input?.focus();
      input?.select();
    });
  }

  // The panel takes focus when it opens, so a keyboard reader lands in the
  // details rather than behind them; the Chat's name takes it back on close.
  let root: HTMLElement | undefined;
  onSettled(() => root?.focus());

  const patch = (write: Partial<Draft>) => setDraft((current) => ({ ...current, ...write }));
  // Reads the Automations record for the Bot the page shows, so a Bot switch
  // reloads the preview instead of keeping the previous Bot's list.
  const automationLoad = () => {
    const botId = untrack(() => props.bot.bot()?.id);
    if (botId) void props.actions.loadAutomations(botId);
  };
  // A Bot whose Local Home lost its pairing cannot run computer actions. The
  // home warns at once and links to the Computer page, where the existing move
  // flow repairs it.
  // The other Computers this User owns, which is where a Bot may move. A move
  // works between Hosted and Local Computers in either direction, so the list
  // names every one of them.
  const targets = () => moveTargets(props.bot.computer(), props.bot.computers());
  // The owner's name, when the Space names it: the User reading the panel, or
  // another User the Space lists.
  function ownerName(): string {
    const owner = props.bot.bot()?.owner ?? "";
    if (owner === props.workspace.account().id) return t("bot.info.owner.you");
    return (
      props.bot.users().find((known) => known.id === owner)?.display_name ??
      t("bot.info.owner.unknown")
    );
  }

  // Whether the reader owns the Bot. Only the owner changes it; another User
  // the Bot is shared with reads the same page read-only.
  const isOwner = () => {
    const known = props.bot.bot();
    return known !== null && known.owner === props.workspace.account().id;
  };

  // A request that arrives while this page already shows its Bot (another
  // surface handing one over) is applied here. This effect is created after
  // the reset above, so a read that lands with a request applies it after the
  // reset rather than before it.
  createEffect(
    () => ({
      intent: props.nav.intent() ?? null,
      bot: props.bot.bot()?.id ?? null,
      owner: isOwner(),
      page: section(),
    }),
    () => untrack(applyProfileRequest),
  );

  // The name the Space gives one User. The signed-in Account still names itself
  // when the People list is unavailable; only another unknown User falls back
  // to an identifier.
  function userName(id: string): string {
    return (
      props.bot.users().find((known) => known.id === id)?.display_name ??
      (id === props.workspace.account().id ? props.workspace.account().display_name : id)
    );
  }

  // The bare scope of an access, for a row whose sibling names the Members.
  function accessScopeLabel(access: BotAccess): string {
    if (access.kind === "owner_only") {
      return t(isOwner() ? "bot.access.onlyYou" : "bot.access.ownerOnly");
    }
    if (access.kind === "everyone") return t("bot.access.everyone");
    return t("bot.access.named");
  }

  // The named Users the Space holds and this page can still name. A shared
  // reader keeps their own row even when the People list is unavailable, but a
  // departed Member's bare identifier is not shown as if it were a name.
  function effectiveNamedIds(access: BotAccess): string[] {
    if (access.kind !== "named") return [];
    const owner = props.bot.bot()?.owner;
    const known = new Set(props.bot.users().map((user) => user.id));
    return [
      ...new Set(
        access.users.filter(
          (id) => id !== owner && (id === props.workspace.account().id || known.has(id)),
        ),
      ),
    ];
  }

  // Takes the owner from the Share sheet to the Model picker on the settings
  // home, where the Personal Model can be switched.
  function switchModelFromShare() {
    closeShare();
    if (section() !== "info") openSection("info");
    queueMicrotask(() => {
      const trigger = root?.querySelector<HTMLButtonElement>(
        ".bot-settings__model .bot-model__trigger",
      );
      trigger?.scrollIntoView?.({ block: "center" });
      trigger?.focus();
    });
  }

  function openMemoryFromShare() {
    closeShare();
    openSection("memory");
  }

  // Choosing a Model saves at once. The level stays one the new Model accepts:
  // the nearest one it offers to what the panel holds, or the Space's default
  // when the Bot follows it. Choosing a Model never names a level the Bot did
  // not choose.
  async function pickModel(model: string): Promise<boolean> {
    if (props.bot.busy()) return false;
    const next = accepted(inUse(props.workspace.models(), model));
    const held = draft().thinking;
    const thinking = held === "" ? "" : (nearestLevel(next, held) ?? "");
    patch({ model, thinking, armedMove: false });
    // An empty choice means the Space's default, which the Space holds as a
    // field of its own rather than as an absent Model. A refused write puts the
    // value the Bot still holds back: a row that kept the refused one would
    // say the Space took it.
    const saved = await props.actions.saveBotModel(
      model === "" ? null : model,
      thinking === "" ? null : thinking,
    );
    if (!saved)
      patch({ model: props.bot.bot()?.model ?? "", thinking: props.bot.bot()?.thinking ?? "" });
    return saved;
  }

  // A level is a choice of its own, saved without touching the Model the Bot
  // already names.
  async function pickThinking(thinking: string) {
    if (props.bot.busy()) return;
    patch({ thinking });
    const model = draft().model;
    const saved = await props.actions.saveBotModel(
      model === "" ? null : model,
      thinking === "" ? null : (thinking as ThinkingLevel),
    );
    if (!saved)
      patch({ model: props.bot.bot()?.model ?? "", thinking: props.bot.bot()?.thinking ?? "" });
  }

  // A click on Back first blurs the field. Wait for that same write before
  // navigating, so a delayed rejection leaves the reader with the error.
  function saveInline(save: () => Promise<boolean>) {
    if (editingBusy() || !isOwner()) return;
    const request = save();
    setSaving(request);
    void request.finally(() => {
      setSaving((current) => (current === request ? null : current));
    });
  }

  function afterSave(move: () => void) {
    const request = saving();
    if (!request) return move();
    const id = props.bot.bot()?.id;
    void request.then((saved) => {
      if (saved && root?.isConnected && props.bot.bot()?.id === id) move();
    });
  }

  async function grant() {
    const path = draft().grant.trim();
    if (path === "" || props.bot.busy()) return;
    await props.actions.grantFolder(path);
    patch({ grant: "" });
  }

  async function readGrant() {
    const path = draft().readGrant.trim();
    if (path === "" || props.bot.busy()) return;
    await props.actions.grantReadFolder(path);
    patch({ readGrant: "" });
  }

  // Widening access asks for the owner's answer, so the switch only shows the
  // risk; taking it away needs no answer.
  async function fullAccess(on: boolean) {
    if (props.bot.busy()) return;
    patch({ armedFull: false, fullWanted: on });
    await props.actions.setFullAccess(on);
    // The Space's word is what the switch shows again, so a write it refused
    // leaves the switch where the Bot really is.
    patch({ fullWanted: null });
  }

  async function reset() {
    if (props.bot.busy()) return;
    if (!draft().armedReset) {
      patch({ armedReset: true });
      return;
    }
    patch({ armedReset: false });
    await props.actions.resetWorkspace();
  }

  async function move() {
    if (props.bot.busy()) return;
    const target = targets().find((known) => known.id === draft().target);
    if (!target) return;
    if (!draft().armedMove) {
      patch({ armedMove: true });
      return;
    }
    patch({ armedMove: false, target: "" });
    await props.actions.moveBotTo(target.id);
  }

  // Keep the native thumb draggable, including when the pointer approaches
  // the edge before the first scroll. Moving away never interrupts scrolling.
  const [scrolling, setScrolling] = createSignal(false);
  const [nearEdge, setNearEdge] = createSignal(false);
  let scrollTimer: ReturnType<typeof setTimeout> | undefined;
  function showScrollThumb() {
    setScrolling(true);
    clearTimeout(scrollTimer);
    scrollTimer = setTimeout(() => setScrolling(false), 1000);
  }
  onCleanup(() => clearTimeout(scrollTimer));

  // Moving between pages puts the keyboard on the Back control the new page
  // starts with, and Back returns it to the row that opened the page.
  let homeScroll = 0;

  function openSection(next: Section) {
    if (section() === next) return;
    cancelPendingBack();
    afterSave(() => {
      if (
        props.workspace.mobile() &&
        history.state?.view === "bots" &&
        history.state.bot === props.bot.bot()?.id
      ) {
        history.pushState({ ...history.state, nehaBotSection: next }, "");
      }
      showDetail(next);
    });
  }

  function showDetail(next: Section) {
    const body = root?.querySelector<HTMLElement>(".page__body");
    homeScroll = body?.scrollTop ?? 0;
    if (body) body.scrollTop = 0;
    setSection(next);
    queueMicrotask(() => root?.querySelector<HTMLElement>("[data-bot-back]")?.focus());
  }

  function backToHome() {
    const from = section();
    if (from === "info") return;
    setSection("info");
    if (ADVANCED.has(from)) setAdvanced(true);
    queueMicrotask(() => {
      const body = root?.querySelector<HTMLElement>(".page__body");
      if (body) body.scrollTop = homeScroll;
      root?.querySelector<HTMLElement>(`[data-bot-tab="${from}"]`)?.focus({ preventScroll: true });
    });
  }

  onSettled(() => {
    function restore() {
      cancelPendingBack();
      if (
        !props.workspace.mobile() ||
        history.state?.view !== "bots" ||
        history.state.bot !== props.bot.bot()?.id ||
        history.state.settings ||
        history.state.search
      )
        return;
      const next = recordedSection() ?? "info";
      if (next === section()) return;
      if (next === "info") backToHome();
      else showDetail(next);
    }
    window.addEventListener("popstate", restore);
    return () => window.removeEventListener("popstate", restore);
  });

  function back() {
    if (section() === "info") {
      cancelPendingBack();
      afterSave(props.nav.onClose);
    } else if (recordedSection() === section()) {
      const from = section();
      cancelPendingBack();
      pendingBack = stepHistoryBackBounded(() => {
        pendingBack = null;
        if (section() !== from) return;
        if (recordedSection() === from) {
          history.replaceState({ ...history.state, nehaBotSection: "info" }, "");
        }
        backToHome();
      });
    } else {
      cancelPendingBack();
      backToHome();
    }
  }

  // Escape steps a detail page back to the home. The home itself is closed by
  // the shell's own layer, so this one exists only while a detail covers it and
  // never answers for the whole panel.
  createTrackedEffect(() => {
    if (section() === "info") return;
    return openShortcutLayer({ id: "bot-section", close: back });
  });

  const moreItems = (): ActionMenuItem[] => {
    const known = props.bot.bot();
    if (known === null) return [];
    const items: ActionMenuItem[] = [];
    if (isOwner()) {
      items.push({
        label: t("plugins.managePlugins"),
        icon: "grid",
        onSelect: () => props.nav.managePlugins("added"),
      });
    }
    if (channelRowVisible()) {
      items.push({
        label: `${t("bot.settings.channel")} · ${channelRowText()}`,
        icon: "message",
        onSelect: () => props.nav.openChannels?.(),
      });
    }
    if (isOwner() && known.primary !== true) {
      items.push({
        label: t("bot.delete.action"),
        icon: "trash",
        danger: true,
        disabled: props.bot.busy(),
        onSelect: () => {
          const known = props.bot.bot();
          if (known) props.nav.requestDelete(known);
        },
      });
    }
    return items;
  };

  return (
    <section
      class="page bot-panel"
      aria-label={t("bot.panel.aria", { name: props.bot.bot()?.name ?? t("bot.loading") })}
      aria-busy={props.bot.bot() === null ? "true" : "false"}
      data-bot-section={section()}
      data-activity-drill={section() === "activity" && activityDrill() ? "true" : undefined}
      ref={root}
      tabindex="-1"
    >
      <Show when={!(section() === "activity" && activityDrill())}>
        <PageHeader
          class="bot-panel__head"
          measure="full"
          backClass="bot-panel__back"
          backDataAttr="data-bot-back"
          backLabel={section() === "info" ? t("common.back") : t("bot.settings.backHome")}
          onBack={back}
          title={
            section() === "activity"
              ? undefined
              : section() === "info"
                ? t("bot.settings.title")
                : (props.bot.bot()?.name ?? t("bot.loading"))
          }
          actions={
            <Show when={section() === "info" && moreItems().length > 0}>
              <div class="bot-panel__more" data-bot-more>
                <ActionMenu
                  label={t("bot.settings.more")}
                  items={moreItems()}
                  actionShape="circle"
                  actionVariant="quiet"
                />
              </div>
            </Show>
          }
        >
          {section() === "activity" ? (
            <h1 class="bot-panel__activity-title">
              <BotAvatar
                name={props.bot.bot()?.name ?? t("bot.loading")}
                picture={props.bot.bot()?.picture ?? null}
                size="sm"
                showDot={false}
                class="bot-panel__activity-avatar"
              />
              <span class="bot-panel__activity-name">
                {props.bot.bot()?.name ?? t("bot.loading")}
              </span>
              <Icon name="chevron-right" size="sm" class="bot-panel__activity-sep" />
              <span class="bot-panel__activity-page">{t("bot.tab.activity")}</span>
            </h1>
          ) : undefined}
        </PageHeader>
      </Show>

      <Show when={props.bot.error()}>
        <Banner tone="error" class="page__error">
          {props.bot.error()}
        </Banner>
      </Show>

      <Show
        when={props.bot.bot()}
        fallback={<EmptyState live class="bot-panel__loading" title={t("bot.loading")} />}
      >
        {(bot) => (
          <div
            class="page__body"
            data-show-thumb={scrolling() || nearEdge() ? "true" : undefined}
            onScroll={showScrollThumb}
            onPointerMove={(event) => {
              if (event.pointerType !== "touch") {
                setNearEdge(event.currentTarget.getBoundingClientRect().right - event.clientX < 22);
              }
            }}
            onPointerLeave={() => setNearEdge(false)}
          >
            <Show
              when={section() !== "info"}
              fallback={
                <BotInfoTab
                  bot={props.bot}
                  workspace={props.workspace}
                  actions={props.actions}
                  nav={props.nav}
                  notifications={props.notifications}
                  current={bot}
                  home={{
                    draft,
                    isOwner,
                    editingBusy,
                    externalBusy,
                    afterSave,
                    saveInline,
                    pickModel,
                    pickThinking,
                    identityOpen,
                    setIdentityOpen,
                    instructionsOpen,
                    setInstructionsOpen,
                    advanced,
                    setAdvanced,
                    openSection,
                    openShare: () => afterSave(() => setShareOpen(true)),
                    openPicture: () => afterSave(() => setEditingPicture(true)),
                    panelFallback: () => root,
                    channelRowVisible,
                    channelRowText,
                  }}
                />
              }
            >
              <div class="bot-settings bot-settings--detail" data-bot-page={section()}>
                <Switch>
                  <Match when={section() === "memory"}>
                    <RulesTab
                      bot={bot}
                      computers={() => props.bot.computers()}
                      boards={() => props.workspace.boards()}
                      isOwner={isOwner}
                      rules={() => props.bot.rules()}
                      memories={() => props.bot.memories()}
                      busy={() => props.bot.busy()}
                      onRulesRemove={props.actions.removeRules}
                      onMemorySave={props.actions.saveMemory}
                      onMemoryRemove={props.actions.removeMemory}
                      parts="memory"
                      memoryNote={t("bot.settings.memory.note", { name: bot().name })}
                    />
                  </Match>

                  <Match
                    when={
                      section() === "share" &&
                      props.bot.bot()?.primary !== true &&
                      isOwner() === false
                    }
                  >
                    <section class="bot-section" aria-label={t("bot.settings.access")}>
                      <h2 class="bot-section__title">{t("bot.settings.access")}</h2>
                      <div class="detail-list">
                        <Row label={t("bot.access.mode")}>
                          <span>{accessScopeLabel(bot().access)}</span>
                        </Row>
                        <Row label={t("bot.info.owner")} note={t("bot.info.owner.note")}>
                          <span>{ownerName()}</span>
                        </Row>
                      </div>
                      <Show when={bot().access.kind === "named"}>
                        <div class="bot-access__members" data-bot-access-members>
                          <h3 class="bot-access__members-title">
                            {t("bot.access.named")}
                            <span class="bot-access__members-count">
                              {effectiveNamedIds(bot().access).length}
                            </span>
                          </h3>
                          <ul class="bot-access__members-list">
                            <For each={effectiveNamedIds(bot().access)}>
                              {(id) => (
                                <li class="bot-access__member" data-bot-access-member={id}>
                                  <Avatar name={userName(id)} small />
                                  <span class="bot-access__member-name">
                                    {id === props.workspace.account().id
                                      ? t("bot.access.member.you", { name: userName(id) })
                                      : userName(id)}
                                  </span>
                                </li>
                              )}
                            </For>
                          </ul>
                        </div>
                      </Show>
                    </section>
                  </Match>

                  <Match when={section() === "computer"}>
                    <ComputerTab
                      computer={() => props.bot.computer()}
                      bot={bot}
                      commands={props.workspace.commands}
                      computers={() => props.bot.computers()}
                      isOwner={isOwner}
                      busy={() => props.bot.busy()}
                      target={() => draft().target}
                      armedMove={() => draft().armedMove}
                      armedReset={() => draft().armedReset}
                      armedFull={() => draft().armedFull}
                      fullWanted={() => draft().fullWanted}
                      grant={() => draft().grant}
                      readGrant={() => draft().readGrant}
                      patch={patch}
                      move={move}
                      reset={reset}
                      fullAccess={fullAccess}
                      addGrant={grant}
                      addReadGrant={readGrant}
                      onGrantRemove={props.actions.dropGrant}
                      onReadGrantRemove={props.actions.dropReadGrant}
                      onOpenApprovals={props.nav.openApprovals}
                      onOpenComputers={props.nav.openComputers}
                    />
                  </Match>

                  <Match when={section() === "tools"}>
                    <BotToolsTab
                      bot={props.bot}
                      workspace={props.workspace}
                      actions={props.actions}
                      nav={props.nav}
                      current={bot}
                    />
                  </Match>

                  <Match when={section() === "activity"}>
                    <ActivityTab
                      commands={props.workspace.commands}
                      status={() => props.bot.status()}
                      computer={() => props.bot.computer()}
                      activity={() => props.bot.activity()}
                      usage={() => bot().usage}
                      active={section() === "activity"}
                      botId={() => bot().id}
                      groupIds={props.bot.groupIds()}
                      onOpenRun={props.nav.openRun}
                      runEvents={props.workspace.runEvents}
                      connectionUncertain={props.workspace.connectionUncertain}
                      current={props.workspace.current}
                      isAdmin={() => {
                        const account = props.workspace.account();
                        return (
                          account.is_admin === true ||
                          account.role === "owner" ||
                          account.role === "admin"
                        );
                      }}
                      onOpenActiveRun={props.nav.openActiveRun}
                      onOpenLimit={props.nav.openConcurrencySettings}
                      onDrillChange={setActivityDrill}
                      workPlan={props.workspace.workPlan}
                      onNeedPlan={
                        props.workspace.ensureWorkPlan
                          ? () =>
                              props.workspace.ensureWorkPlan?.(bot().id) ?? Promise.resolve(false)
                          : undefined
                      }
                    />
                  </Match>

                  <Match when={section() === "rules"}>
                    <RulesTab
                      bot={bot}
                      computers={() => props.bot.computers()}
                      boards={() => props.workspace.boards()}
                      isOwner={isOwner}
                      rules={() => props.bot.rules()}
                      memories={() => props.bot.memories()}
                      busy={() => props.bot.busy()}
                      onRulesRemove={props.actions.removeRules}
                      onMemorySave={props.actions.saveMemory}
                      onMemoryRemove={props.actions.removeMemory}
                      onOpenApprovals={props.nav.openApprovals}
                      parts={isOwner() ? "rules" : "memory"}
                      memoryNote={
                        isOwner() ? undefined : t("bot.settings.memory.note", { name: bot().name })
                      }
                    />
                  </Match>

                  <Match when={section() === "automations"}>
                    <BotAutomations
                      bot={bot()}
                      soloLocal={props.workspace.soloLocal()}
                      standing={props.bot.standing()}
                      onLoad={automationLoad}
                      onManage={props.nav.openAutomations}
                    />
                  </Match>
                </Switch>
              </div>
            </Show>

            <Show when={editingPicture() && isOwner()}>
              <FaultBoundary modal onClose={() => setEditingPicture(false)}>
                <Loading fallback={null}>
                  <BotPictureDialog
                    name={bot().name}
                    initial={bot().picture}
                    busy={props.bot.busy()}
                    onClose={() => setEditingPicture(false)}
                    onSave={(next) => props.actions.saveBotPicture(next)}
                  />
                </Loading>
              </FaultBoundary>
            </Show>
          </div>
        )}
      </Show>
      <Show when={shareOpen() ? props.bot.bot() : null}>
        {(shown) => (
          <BotShare
            bot={shown()}
            account={props.workspace.account()}
            users={props.bot.users()}
            computer={props.bot.computer()}
            models={props.workspace.models()}
            providers={props.workspace.providers()}
            deploymentCredit={props.workspace.deploymentCredit()}
            commands={props.workspace.commands}
            busy={props.bot.busy()}
            soloLocal={props.workspace.soloLocal() === true}
            canSendCopy={props.nav.shareAsTemplate !== undefined}
            onAccess={props.actions.updateBotAccess}
            onPrepareCopy={() => props.nav.shareAsTemplate?.(shown())}
            onOpenMemory={openMemoryFromShare}
            onSwitchModel={switchModelFromShare}
            onUseDefaultModel={() => pickModel("")}
            publicPagesEnabled={props.workspace.publicPagesEnabled()}
            tempChatEnabled={props.workspace.tempChatEnabled()}
            templateLink={props.workspace.templateLink()}
            onTemplateLinkChanged={props.nav.templateLinkChanged}
            onClose={closeShare}
          />
        )}
      </Show>
    </section>
  );
}
