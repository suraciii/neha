import { createEffect, createSignal, For, Show } from "solid-js";
import {
  type Bot,
  type ChatStatus,
  type Commands,
  type Computer,
  computerOffersScreen,
  type RunActivity,
} from "@/shared/api";
import { permissionKind, permissionState, t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import {
  computerKind,
  computerSharing,
  localComputerCanWatch,
  localComputerIsHere,
} from "../model/computer";
import { planProgress, runningTool } from "../model/runs";
import { listSubagents, type SubagentItem, type SubagentListItem } from "../model/runtime";
import { SubagentList } from "./chat/ChatHeader";
import "./ComputerPanel.css";

// The viewport that gives the Chat its third column: the roster and the panel
// leave the conversation the room a single reading column needs. Below it the
// panel is absent and the Chat keeps the whole main area.
export const COMPUTER_PANEL_MEDIA = "(min-width: 1280px)";

interface ComputerPanelProps {
  // The Bot whose Chat is on screen, while the page has read it.
  bot: Bot | null;
  // The Computer the Bot works on, from the same read.
  computer: Computer | null;
  // What the Chat is doing, from its merged projection: the header and this
  // panel read the same word.
  status: ChatStatus;
  // The Run the page follows, while it has any: its step, tools, and plan.
  activity: RunActivity | null;
  // The signed-in User, so a remote Local screen is offered only to its owner.
  accountId: string;
  commands: Commands;
  conversationId: string | null;
  background?: SubagentItem[];
  // The Computer paired to this desktop shell, null in a browser, and undefined
  // only while the shell's one-shot read is pending.
  localComputerId?: string | null;
  // Opens the Chat's existing screen surface. The Local connection is read-only.
  onWatch: () => void;
  // Whether the Chat's Screen is open over the conversation. The static
  // preview collapses while it is, so one Computer never shows two screens.
  screenOpen?: boolean;
}

// The Chat's current state in the reader's language. A wait names the User it
// waits for, as the roster does; the header says which answer it waits on.
function statusOf(status: ChatStatus): string {
  if (status === "working") return t("chat.working");
  if (status === "waiting") return t("roster.waiting");
  if (status === "failed") return t("chat.failed");
  return t("bot.activity.status.idle");
}

// The Computer a Bot works on, as the Chat shows it beside the roster: its
// name, kind, status, sharing, and the Workspace the Space names. This machine's
// Local screen is status-only; another browser may open a read-only viewer.
export default function ComputerPanel(props: ComputerPanelProps) {
  const [recent, setRecent] = createSignal<SubagentListItem[]>([]);
  const [revision, setRevision] = createSignal(0);
  let generation = 0;
  createEffect(
    () =>
      [
        props.conversationId,
        revision(),
        (props.background ?? []).map((item) => `${item.subagent}:${item.status}`).join("|"),
      ] as const,
    ([conversation]) => {
      const current = ++generation;
      if (conversation === null) {
        setRecent([]);
        return;
      }
      // Re-read when the live background changes or a row stops: a recent
      // snapshot must not keep a terminal Run as running after its background
      // line disappears.
      void listSubagents(props.commands, conversation)
        .then((items) => {
          if (current === generation) setRecent(items.slice(0, 20));
        })
        .catch(() => {
          // The active background projection remains useful when the broader
          // recent read is unavailable.
        });
    },
  );
  const refreshRecent = () => setRevision((value) => value + 1);
  const subagents = (): SubagentItem[] => {
    const active = props.background ?? [];
    const activeIds = new Set(active.map((item) => item.subagent));
    return [...active, ...recent().filter((item) => !activeIds.has(item.subagent))];
  };
  const plan = () => planProgress(props.activity?.plan ?? []);
  const step = () => props.activity?.step ?? 0;
  const tool = () => runningTool(props.activity?.actions ?? []);
  const percent = () => {
    const { done, total } = plan();
    return total === 0 ? 0 : Math.round((done / total) * 100);
  };
  const screenOffered = () => computerOffersScreen(props.computer);
  // A Computer with a screen opens it from the preview frame; while the Screen
  // is open the frame is gone rather than duplicated beside the conversation.
  const preview = () => screenOffered() && props.screenOpen !== true;
  const note = (): "screen" | "local" | "hosted" | null => {
    if (screenOffered()) return preview() ? "screen" : null;
    if (props.computer?.kind === "hosted") return "hosted";
    if (props.computer?.kind === "local" && props.computer.screen === true) return "local";
    return null;
  };
  const localHere = () => localComputerIsHere(props.computer, props.localComputerId);
  const localViewing = () => props.computer?.supports_local_viewing === true;
  const localWatchable = () =>
    localComputerCanWatch(props.computer, props.bot, props.accountId, props.localComputerId);
  const viewers = () => Math.max(0, props.computer?.screen_viewers ?? 0);
  // A Desktop states its worker's phase; a Computer without a screen keeps the
  // online or offline word the record and its channel agree on.
  const desktopState = (): "asleep" | "starting" | "awake" | null => {
    const computer = props.computer;
    if (computer === null || !screenOffered()) return null;
    if (computer.starting) return "starting";
    if (computer.asleep) return "asleep";
    return "awake";
  };
  const computerState = (): string => {
    const state = desktopState();
    if (state === "starting") return t("computer.state.starting");
    if (state === "asleep") return t("computer.state.asleep");
    if (state === "awake") return t("computer.state.awake");
    return props.computer?.online === true ? t("chat.online") : t("chat.offline");
  };
  // Only an awake Desktop reads as online; a sleeping or starting one is a
  // plain state, not an offline alarm.
  const computerOnline = (): boolean =>
    desktopState() === "awake" || (desktopState() === null && props.computer?.online === true);

  // What the clickable preview says it opens.
  const previewText = (): string => {
    if (desktopState() === "asleep") return t("computer.panel.desktopAsleep");
    if (desktopState() === "starting") return t("computer.panel.desktopStarting");
    return t("computer.panel.screen");
  };
  // The compact status row for a Computer that offers no screen to this client.
  const compactText = (): string => {
    if (props.computer?.kind === "local") {
      if (props.computer.screen !== true) return t("computer.panel.localNoScreen");
      return localHere() ? t("computer.panel.localScreenHere") : t("computer.panel.localScreen");
    }
    if (props.computer?.kind === "hosted") return t("computer.panel.noScreen");
    return t("chat.loading");
  };

  return (
    <aside class="computer" aria-labelledby="computer-panel-title">
      <div class="computer__head">
        <h2 class="computer__title" id="computer-panel-title">
          {t("computer.panel.title")}
        </h2>
        {/* The panel belongs to the Chat's Bot, so the Bot names itself here. */}
        <Show when={props.bot}>
          {(bot) => (
            <span class="computer__bot">
              <BotAvatar
                name={bot().name}
                size="sm"
                shape={bot().picture?.shape}
                colour={bot().picture?.colour}
                value={bot().picture?.value ?? undefined}
              />
              <span class="computer__bot-name">{bot().name}</span>
            </span>
          )}
        </Show>
      </div>

      {/* The 16:10 frame is the Screen's own entry: choosing it opens the same
          surface the Chat's Screen control does. */}
      <Show when={preview()}>
        <button
          class="computer__screen computer__screen--button"
          type="button"
          onClick={props.onWatch}
        >
          <Icon name="monitor" size="lg" />
          <span class="computer__screen-text">{previewText()}</span>
        </button>
      </Show>
      {/* A Computer with no screen keeps the compact status row. */}
      <Show when={!screenOffered()}>
        <div class="computer__screen computer__screen--compact">
          <Icon name="monitor" size="lg" />
          <span class="computer__screen-text">{compactText()}</span>
        </div>
      </Show>
      <Show when={note()}>
        {(kind) => (
          <p class="computer__note">
            {kind() === "screen"
              ? t("computer.panel.screenNote")
              : kind() === "local"
                ? localViewing()
                  ? t("computer.panel.localScreenNote")
                  : t("computer.panel.localViewingUnavailable")
                : t("computer.panel.noScreenNote")}
          </p>
        )}
      </Show>
      <Show when={props.computer?.kind === "local" && props.computer.screen === true}>
        <Show when={viewers() > 0}>
          <p class="computer__viewers" role="status">
            {viewers() === 1
              ? t("computer.panel.viewers.one")
              : t("computer.panel.viewers.many", { count: viewers() })}
          </p>
        </Show>
        <Show when={localWatchable()}>
          <button class="btn btn--quiet computer__watch" type="button" onClick={props.onWatch}>
            <Icon name="monitor" size="sm" />
            {t("computer.panel.watch")}
          </button>
        </Show>
      </Show>

      <Show when={props.computer?.kind === "local"}>
        <section class="computer__apps" aria-labelledby="computer-apps-title">
          <h3 class="computer__section" id="computer-apps-title">
            {t("computer.appControl.title")}
          </h3>
          <dl class="computer__facts">
            <div class="computer__fact">
              <dt>{t("computer.appControl.status")}</dt>
              <dd>
                {props.computer?.app_control === true
                  ? t("computer.appControl.available")
                  : t("computer.appControl.unavailable")}
              </dd>
            </div>
            <div class="computer__fact">
              <dt>{t("computer.appControl.access")}</dt>
              <dd>{t("computer.appControl.ownerOnly")}</dd>
            </div>
          </dl>
        </section>
      </Show>

      <Show when={(props.computer?.permissions?.length ?? 0) > 0}>
        <section class="computer__permissions" aria-labelledby="computer-permissions-title">
          <h3 class="computer__section" id="computer-permissions-title">
            {t("computer.panel.permissions")}
          </h3>
          <dl class="computer__facts">
            <For each={props.computer?.permissions ?? []}>
              {(permission) => (
                <div class="computer__fact">
                  <dt>{permissionKind(permission.kind)}</dt>
                  <dd>{permissionState(permission.state)}</dd>
                </div>
              )}
            </For>
          </dl>
        </section>
      </Show>

      <Show
        when={props.computer}
        fallback={
          <p class="computer__loading" role="status">
            {t("chat.loading")}
          </p>
        }
      >
        {(computer) => (
          <>
            <h3 class="computer__section">{t("computer.panel.details")}</h3>
            <dl class="computer__facts">
              <div class="computer__fact">
                <dt>{t("bot.computer.name")}</dt>
                <dd>{computer().name}</dd>
              </div>
              <div class="computer__fact">
                <dt>{t("bot.computer.kind")}</dt>
                <dd>{computerKind(computer())}</dd>
              </div>
              <div class="computer__fact">
                <dt>{t("bot.computer.status")}</dt>
                <dd>
                  <span class={computerOnline() ? "state-text state-text--online" : "state-text"}>
                    {computerState()}
                  </span>
                </dd>
              </div>
              <div class="computer__fact">
                <dt>{t("bot.computer.sharing")}</dt>
                <dd>{computerSharing(computer().sharing)}</dd>
              </div>
              {/* A Local Computer's record names no Workspace: the machine keeps
                  it, and the Space holds no copy. Say nothing rather than invent
                  one. */}
              <Show when={computer().workspace !== ""}>
                <div class="computer__fact">
                  <dt>{t("bot.computer.workspace")}</dt>
                  <dd class="mono">{computer().workspace}</dd>
                </div>
              </Show>
            </dl>
          </>
        )}
      </Show>

      <section class="computer__work" aria-labelledby="computer-work-title">
        <h3 class="computer__work-title" id="computer-work-title">
          {t("computer.work.title")}
        </h3>
        <p class={`computer__state computer__state--${props.status}`}>{statusOf(props.status)}</p>
        <Show
          when={plan().total > 0}
          fallback={
            <Show when={step() > 0}>
              <p class="computer__now">
                <span>{t("chat.activity.step", { count: step() })}</span>
                <Show when={tool()}>
                  {(name) => (
                    <>
                      <span class="computer__dot" aria-hidden="true">
                        ·
                      </span>
                      <span class="computer__tool">{name()}</span>
                    </>
                  )}
                </Show>
              </p>
            </Show>
          }
        >
          <div class="computer__progress">
            <span
              class="computer__bar"
              role="progressbar"
              aria-label={t("bot.activity.plan")}
              aria-valuemin={0}
              aria-valuemax={plan().total}
              aria-valuenow={plan().done}
              aria-valuetext={t("chat.activity.progress", {
                done: plan().done,
                total: plan().total,
              })}
            >
              <span class="computer__bar-fill" style={{ width: `${percent()}%` }} />
            </span>
            <span class="computer__count">
              {t("chat.activity.plan.count", { done: plan().done, total: plan().total })}
            </span>
          </div>
        </Show>
      </section>

      <Show when={subagents().length > 0}>
        <section class="computer__subagents" aria-labelledby="computer-subagents-title">
          <h3 class="computer__section" id="computer-subagents-title">
            {t("chat.subagent.title")}
          </h3>
          <SubagentList
            items={subagents()}
            commands={props.commands}
            accountId={props.accountId}
            onChanged={refreshRecent}
          />
        </section>
      </Show>
    </aside>
  );
}
