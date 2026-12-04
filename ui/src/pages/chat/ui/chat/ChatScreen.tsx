import type { Component } from "solid-js";
import { createEffect, createSignal, Show } from "solid-js";
import { computerOffersScreen } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import type { ScreenPanelProps } from "../ScreenPanel";
import type { ChatViewProps } from "./props";

// The frame buffer client is only needed once the reader opens a screen. Keep
// it out of the first shell and its modulepreload list, where it would compete
// with the Chat the reader is actually waiting for. A failed chunk is a
// recoverable Screen failure, not a reactive halt.
type ScreenPanelComponent = Component<ScreenPanelProps>;

type ChatScreenProps = Pick<
  ChatViewProps,
  "computer" | "screenOpen" | "bot" | "onScreenToggle" | "claim" | "onClaimed"
>;

export default function ChatScreen(props: ChatScreenProps) {
  const [screenPanel, setScreenPanel] = createSignal<ScreenPanelComponent | null>(null);
  const [screenPanelFailed, setScreenPanelFailed] = createSignal(false);
  createEffect(
    () => {
      const bot = props.bot;
      if (!props.screenOpen || !computerOffersScreen(props.computer) || !bot) return null;
      return { id: bot.id };
    },
    (request) => {
      if (!request) return;
      setScreenPanelFailed(false);
      void import("../ScreenPanel")
        .then((module) => {
          setScreenPanel(() => module.default);
        })
        .catch(() => {
          setScreenPanelFailed(true);
        });
    },
  );

  return (
    <Show when={props.screenOpen && computerOffersScreen(props.computer) && props.bot}>
      {(bot) => (
        <Show
          when={screenPanelFailed()}
          fallback={
            <Show
              when={screenPanel()}
              fallback={
                <section class="screen" aria-label={t("screen.aria")}>
                  <header class="screen__head">
                    <h2 class="screen__title">{t("screen.title")}</h2>
                    <button
                      class="screen__close"
                      type="button"
                      onClick={props.onScreenToggle}
                      aria-label={t("screen.close")}
                    >
                      <Icon name="x" size="sm" />
                    </button>
                  </header>
                  <p class="screen__note" role="status">
                    {t("screen.note.starting")}
                  </p>
                </section>
              }
            >
              {(Panel) => {
                const PanelView = Panel();
                return (
                  <PanelView
                    bot={bot().id}
                    onClose={props.onScreenToggle}
                    claim={props.claim}
                    onClaimed={props.onClaimed}
                  />
                );
              }}
            </Show>
          }
        >
          <section class="screen" aria-label={t("screen.aria")}>
            <header class="screen__head">
              <h2 class="screen__title">{t("screen.title")}</h2>
              <button
                class="screen__close"
                type="button"
                onClick={props.onScreenToggle}
                aria-label={t("screen.close")}
              >
                <Icon name="x" size="sm" />
              </button>
            </header>
            <p class="screen__note" role="alert">
              {t("screen.note.failed")}
              <a class="screen__retry" href="/">
                {t("screen.retry")}
              </a>
            </p>
          </section>
        </Show>
      )}
    </Show>
  );
}
