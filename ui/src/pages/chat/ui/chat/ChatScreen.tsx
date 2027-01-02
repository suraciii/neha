import type { Component } from "solid-js";
import { createEffect, createSignal, createUniqueId, onCleanup, Show } from "solid-js";
import type {
  Account,
  Bot,
  ChatStatus,
  Commands,
  Computer,
  ComputerCapability,
  FileSummary,
  RunActivity,
  VaultEntry,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { holdFocusIn, openShortcutLayer, useModalLayer } from "@/shared/lib/interaction";
import IconButton from "@/shared/ui/IconButton";
import { computerCanControl } from "../../model/computer";
import type { ScreenState } from "../../model/screen";
import {
  loadScreenPanel,
  preloadScreenPanelWhenIdle,
  SCREEN_PANEL_LOAD_TIMEOUT_MS,
  screenAvailable,
} from "../preloadScreenPanel";
import type { ScreenPanelProps } from "../ScreenPanel";

// The frame buffer client is only needed once the reader opens a screen. Keep
// it out of the first shell and its modulepreload list, where it would compete
// with the Chat the reader is actually waiting for. A failed chunk is a
// recoverable Screen failure, not a reactive halt.
type ScreenPanelComponent = Component<ScreenPanelProps>;

interface ChatScreenProps {
  account: Account;
  computer: Computer | null;
  localComputerId?: string | null;
  screenOpen: boolean;
  onScreenPhaseChange?: (state: ScreenState) => void;
  bot: Bot | null;
  status: ChatStatus;
  computerCapability?: ComputerCapability | null;
  onScreenToggle: () => void;
  claim: boolean;
  onClaimed: () => void;
  mobile?: boolean;
  conversationId: string;
  retiring?: boolean;
  vaultEntries?: VaultEntry[];
  activity: RunActivity | null;
  activities?: RunActivity[];
  files: Record<string, FileSummary>;
  commands?: Commands;
}

// The Screen panel is loaded on demand. While it loads, or when its chunk
// fails, the Chat still shows a surface with the same room contract: a phone
// gets the dialog, focus trap, and Escape that the loaded panel would own.
function ChunkFallback(props: {
  botName: string | undefined;
  mobile: boolean;
  failed: boolean;
  onClose: () => void;
  onPhaseChange?: (state: ScreenState) => void;
}) {
  let root: HTMLElement | undefined;
  let close: HTMLButtonElement | undefined;
  const title = () =>
    props.botName ? t("screen.titleFor", { name: props.botName }) : t("screen.title");
  // The phone's loading or failed surface is the same covering room the
  // loaded panel will register.
  useModalLayer(() => props.mobile);

  // A chunk that is still loading reports starting; a failed chunk reports
  // failed, so the Computer panel never claims an unopened screen is live.
  createEffect(
    () => props.failed,
    (failed) => {
      props.onPhaseChange?.(failed ? "failed" : "starting");
    },
  );

  // Both the keyboard trap and Escape follow the room as the viewport crosses
  // the phone boundary, including while this failed fallback stays open.
  createEffect(
    () => props.mobile,
    (mobile) => {
      if (!mobile) return;
      close?.focus({ preventScroll: true });
      const releaseFocus = holdFocusIn({ panel: () => root, fallback: () => close });
      const removeShortcut = openShortcutLayer({ id: "screen", close: props.onClose });
      return () => {
        removeShortcut();
        releaseFocus();
      };
    },
  );

  return (
    // biome-ignore lint/a11y/useAriaPropsSupportedByRole: the phone's room is a dialog; the inline fallback is a region.
    <section
      ref={root}
      class={props.mobile ? "screen screen--room" : "screen"}
      role={props.mobile ? "dialog" : undefined}
      aria-modal={props.mobile ? "true" : undefined}
      aria-label={t("screen.aria")}
    >
      <header class="screen__head">
        <Show when={props.mobile}>
          <IconButton
            icon="chevron-left"
            label={t("screen.back")}
            class="page__back screen__back"
            ref={(element) => {
              close = element;
            }}
            onClick={props.onClose}
          />
        </Show>
        <h2 class="screen__title">{title()}</h2>
        <Show when={!props.mobile}>
          <IconButton
            icon="x"
            label={t("screen.close")}
            class="screen__close"
            ref={(element) => {
              close = element;
            }}
            onClick={props.onClose}
          />
        </Show>
      </header>
      <div class={props.failed ? "screen__viewport screen__viewport--failed" : "screen__viewport"}>
        <div class="screen__overlay">
          <div class="screen__note">
            <span class="screen__message" role={props.failed ? "alert" : "status"}>
              <span>{props.failed ? t("screen.note.failed") : t("screen.note.starting")}</span>
            </span>
            <Show when={props.failed}>
              <div class="screen__actions">
                <a class="screen__retry" href="/">
                  {t("screen.retry")}
                </a>
              </div>
            </Show>
          </div>
        </div>
      </div>
    </section>
  );
}

export default function ChatScreen(props: ChatScreenProps) {
  const [screenPanel, setScreenPanel] = createSignal<ScreenPanelComponent | null>(null);
  const [screenPanelFailed, setScreenPanelFailed] = createSignal(false);
  // The conditions under which this client may open a screen: a Hosted
  // Computer, or a remote Local Computer this browser may watch. The Local
  // Computer paired to this device keeps its screen here and never opens a
  // viewer.
  const available = () =>
    screenAvailable(props.computer, props.bot, props.account.id, props.localComputerId);
  // Hosted Computers keep the existing watch-and-control surface. A remote
  // Local Computer can use it only when its daemon advertises control; an
  // older or watch-only daemon keeps the same viewer locked read-only.
  const readOnly = () =>
    !computerCanControl(props.computer, props.bot, props.account.id, props.localComputerId);

  // A Chat whose Bot has a screen warms the panel's chunk while the browser is
  // idle, so the press that opens the Screen mounts it from memory instead of
  // downloading it before the Space hears about the screen at all. A Local
  // Computer paired to this device has nothing this client may open, so it
  // warms nothing.
  createEffect(
    () => {
      const bot = props.bot;
      if (!bot || props.retiring || !available()) return null;
      return bot.id;
    },
    (bot) => {
      if (bot === null) return;
      return preloadScreenPanelWhenIdle();
    },
  );

  // A phone's screen is a history step of its own, above the Chat. The step
  // lives here rather than in the lazy panel: the loading and failure
  // surfaces are rooms too, and a phone can change width while the screen is
  // open. A unique token tells this Chat's step from a stale marker left by a
  // reload or another viewer.
  const stepToken = createUniqueId();
  let screenStep = false;
  const screenState = (): Record<string, unknown> | null => {
    const state = history.state as Record<string, unknown> | null;
    return state !== null && typeof state === "object" ? state : null;
  };
  const stateChat = (state: Record<string, unknown> | null): unknown => state?.chat;
  const screenEntry = (): boolean => {
    const state = screenState();
    return state?.nehaScreen === stepToken && stateChat(state) === props.conversationId;
  };

  createEffect(
    () => ({
      open: props.screenOpen,
      mobile: props.mobile === true,
      chat: props.conversationId,
      retiring: props.retiring === true,
    }),
    ({ open, mobile, chat, retiring }) => {
      const state = screenState();
      const current = stateChat(state) === chat;
      if (retiring) {
        // A view on its way out releases the step it owns; the Chat on screen
        // owns the screen from now on. A step another pane owns stays put.
        if (screenStep && screenEntry()) {
          screenStep = false;
          history.back();
        }
        return;
      }
      if (open && mobile) {
        if (!screenEntry()) {
          history.pushState({ ...state, chat, nehaScreen: stepToken }, "");
        }
        screenStep = true;
        return;
      }
      if (screenStep && screenEntry()) {
        screenStep = false;
        history.back();
        return;
      }
      screenStep = false;
      // A marker on this Chat's own entry that no open screen owns (a reload,
      // or a screen closed by leaving) is dropped without moving through
      // history.
      if (current && state?.nehaScreen !== undefined && state.nehaScreen !== stepToken) {
        const { nehaScreen: _stale, ...rest } = state;
        history.replaceState(rest, "");
      }
    },
  );

  // Back closes the room, and Forward opens it again: the browser and the
  // screen stay one story. The listener lives while this Chat is a phone, not
  // only while the screen is open, so Forward can restore it.
  createEffect(
    () => props.mobile === true && props.retiring !== true,
    (mobile) => {
      if (!mobile) return;
      const onPop = () => {
        if (screenEntry() === props.screenOpen) return;
        props.onScreenToggle();
      };
      window.addEventListener("popstate", onPop);
      return () => window.removeEventListener("popstate", onPop);
    },
  );

  onCleanup(() => {
    if (screenStep && screenEntry()) {
      screenStep = false;
      history.back();
    }
  });
  // An open Screen waits a bounded time for the panel's chunk, so a chunk that
  // never arrives becomes a retryable failure instead of the starting note
  // forever. Only this explicit open is timed; the idle warm-up stays silent.
  // Closing the screen, changing Bot, or unmounting cancels this open's wait
  // and ignores its answer, while the shared load keeps its promise so a chunk
  // that arrives after the wait mounts on the next open.
  createEffect(
    () => {
      const bot = props.bot;
      if (!props.screenOpen || props.retiring || !available() || !bot) return null;
      return { id: bot.id };
    },
    (request) => {
      if (!request) return;
      let cancelled = false;
      const timer = setTimeout(() => {
        if (!cancelled) setScreenPanelFailed(true);
      }, SCREEN_PANEL_LOAD_TIMEOUT_MS);
      const cancel = () => {
        cancelled = true;
        clearTimeout(timer);
      };
      setScreenPanelFailed(false);
      void loadScreenPanel()
        .then((module) => {
          if (cancelled) return;
          cancel();
          setScreenPanel(() => module.default);
        })
        .catch(() => {
          if (cancelled) return;
          cancel();
          setScreenPanelFailed(true);
        });
      return cancel;
    },
  );

  return (
    <Show when={props.screenOpen && !props.retiring && available() && props.bot}>
      {(bot) => (
        <Show
          when={screenPanelFailed()}
          fallback={
            <Show
              when={screenPanel()}
              keyed
              fallback={
                <ChunkFallback
                  botName={bot().name}
                  mobile={props.mobile === true}
                  failed={false}
                  onClose={props.onScreenToggle}
                  onPhaseChange={props.onScreenPhaseChange}
                />
              }
            >
              {(PanelView) => (
                <PanelView
                  bot={bot().id}
                  botName={bot().name}
                  onClose={props.onScreenToggle}
                  immersive={props.mobile === true}
                  claim={props.claim}
                  onClaimed={props.onClaimed}
                  readOnly={readOnly()}
                  computer={props.computer}
                  accountId={props.account.id}
                  status={props.status}
                  computerCapability={props.computerCapability}
                  onStateChange={props.onScreenPhaseChange}
                  vaultEntries={props.vaultEntries}
                  commands={props.commands}
                  files={props.files}
                  activity={props.activity}
                  activities={props.activities}
                />
              )}
            </Show>
          }
        >
          <ChunkFallback
            botName={bot().name}
            mobile={props.mobile === true}
            failed={true}
            onClose={props.onScreenToggle}
            onPhaseChange={props.onScreenPhaseChange}
          />
        </Show>
      )}
    </Show>
  );
}
