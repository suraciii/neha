import type { JSX } from "@solidjs/web";
import { createSignal, For, Show } from "solid-js";
import type { Account, BoardView, Bot, Commands, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import TabBar from "@/shared/ui/TabBar";
import BotLibrary from "./BotLibrary";
import type { BotPanelEntry } from "./BotPanel";

const tabs = ["activity", "library"] as const;

export default function ChatSidebar(props: {
  bot: Bot;
  account: Account;
  users: User[];
  boards?: BoardView[];
  commands: Commands;
  pageEvents: number;
  fileEvents: number;
  automations: boolean;
  onBot: (tab: BotPanelEntry) => void;
  onClose: () => void;
  children: JSX.Element;
}) {
  const [tab, setTab] = createSignal<(typeof tabs)[number]>("activity");

  return (
    <aside class="computer" aria-label={t("bot.panel.aria", { name: props.bot.name })}>
      <header class="computer__head computer__head--identity">
        <button
          class="icon-btn computer__settings"
          type="button"
          aria-label={t("roster.menu.detailsFor", { name: props.bot.name })}
          title={t("roster.menu.detailsFor", { name: props.bot.name })}
          onClick={() => props.onBot("info")}
        >
          <Icon name="gear" />
        </button>
        <button
          class="icon-btn computer__close"
          type="button"
          aria-label={t("chat.sidebar.close")}
          title={t("chat.sidebar.close")}
          onClick={props.onClose}
        >
          <Icon name="x" />
        </button>
        <div class="computer__identity">
          <BotAvatar name={props.bot.name} size="xl" picture={props.bot.picture} />
          <h2 class="computer__bot-name" title={props.bot.name}>
            {props.bot.name}
          </h2>
        </div>
      </header>
      <TabBar class="computer__tabs" label={t("bot.tabs")}>
        <For each={tabs}>
          {(name) => (
            <button
              type="button"
              role="tab"
              class="tab-pill"
              id={`sidebar-${name}`}
              aria-selected={tab() === name ? "true" : "false"}
              aria-controls={`sidebar-panel-${name}`}
              tabindex={tab() === name ? 0 : -1}
              onClick={() => setTab(name)}
              onKeyDown={(event) => {
                if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
                event.preventDefault();
                const next =
                  event.key === "Home" || (event.key !== "End" && name === "library")
                    ? "activity"
                    : "library";
                setTab(next);
                document.getElementById(`sidebar-${next}`)?.focus();
              }}
            >
              {t(`bot.tab.${name}`)}
            </button>
          )}
        </For>
      </TabBar>
      <div
        role="tabpanel"
        id="sidebar-panel-activity"
        aria-labelledby="sidebar-activity"
        hidden={tab() !== "activity"}
      >
        <div class="computer__shortcuts">
          <Show when={props.automations}>
            <button type="button" onClick={() => props.onBot("standing")}>
              <Icon name="clock" />
              {t("bot.tab.standing")}
              <Icon name="chevron-right" size="sm" />
            </button>
          </Show>
          <button type="button" onClick={() => props.onBot("rules")}>
            <Icon name="book" />
            {t("bot.tab.rules")}
            <Icon name="chevron-right" size="sm" />
          </button>
        </div>
        {props.children}
      </div>
      <div
        role="tabpanel"
        id="sidebar-panel-library"
        aria-labelledby="sidebar-library"
        hidden={tab() !== "library"}
      >
        <Show when={tab() === "library"}>
          <BotLibrary
            bot={props.bot}
            account={props.account}
            users={props.users}
            boards={props.boards ?? []}
            commands={props.commands}
            pageEvents={props.pageEvents}
            fileEvents={props.fileEvents}
          />
        </Show>
      </div>
    </aside>
  );
}
