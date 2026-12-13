import type { JSX } from "@solidjs/web";
import { For, Show } from "solid-js";
import type { Account, BoardView, Bot, Commands, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import TabBar from "@/shared/ui/TabBar";
import BotLibrary from "./BotLibrary";
import type { BotPanelEntry } from "./BotPanel";

const tabs = ["activity", "library"] as const;

export type SidebarTab = (typeof tabs)[number];

export default function ChatSidebar(props: {
  bot: Bot;
  account: Account;
  users: User[];
  boards?: BoardView[];
  commands: Commands;
  pageEvents: number;
  fileEvents: number;
  // The overview's tab is the page's: a compact overview is a navigation step,
  // so Back must restore the tab the reader left instead of remounting Activity.
  tab: SidebarTab;
  onTab: (tab: SidebarTab) => void;
  onBot: (tab: BotPanelEntry) => void;
  onClose: () => void;
  children: JSX.Element;
}) {
  const select = (name: SidebarTab) => props.onTab(name);

  return (
    <aside
      class="computer"
      id="bot-overview"
      aria-label={t("bot.panel.aria", { name: props.bot.name })}
    >
      <header class="computer__head computer__head--identity">
        <button
          class="icon-btn computer__settings"
          type="button"
          aria-label={t("bot.settings.title")}
          title={t("bot.settings.title")}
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
              aria-selected={props.tab === name ? "true" : "false"}
              aria-controls={`sidebar-panel-${name}`}
              tabindex={props.tab === name ? 0 : -1}
              onClick={() => select(name)}
              onKeyDown={(event) => {
                if (!["ArrowLeft", "ArrowRight", "Home", "End"].includes(event.key)) return;
                event.preventDefault();
                const next =
                  event.key === "Home" || (event.key !== "End" && name === "library")
                    ? "activity"
                    : "library";
                select(next);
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
        hidden={props.tab !== "activity"}
      >
        {props.children}
      </div>
      <div
        role="tabpanel"
        id="sidebar-panel-library"
        aria-labelledby="sidebar-library"
        hidden={props.tab !== "library"}
      >
        <Show when={props.tab === "library"}>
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
