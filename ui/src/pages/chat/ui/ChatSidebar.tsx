import type { JSX } from "@solidjs/web";
import { For, Show } from "solid-js";
import type { Account, BoardView, Bot, Commands, Group, Message, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import IconButton from "@/shared/ui/IconButton";
import TabBar from "@/shared/ui/TabBar";
import type { LibraryOrigin } from "../model/libraryOrigin";
import BotLibrary from "./BotLibrary";
import type { BotPanelEntry } from "./BotPanel";

const tabs = ["activity", "library"] as const;

export type SidebarTab = (typeof tabs)[number];

export default function ChatSidebar(props: {
  bot: Bot;
  soloLocal?: boolean;
  // Whether the Space serves public Pages, so the Library's Page viewer may
  // offer an owner a public read-only link.
  publicPagesEnabled?: boolean;
  account: Account;
  users: User[];
  groups?: Group[];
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
  /** The phone's full-page details use Back and put settings in the corner. */
  fullPage?: boolean;
  // The single Chat on screen and its loaded Messages, so a Library row may
  // offer a locate entry for its real origin.
  chatId?: string | null;
  messages?: readonly Message[];
  onLocate?: (origin: LibraryOrigin) => void;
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
        <Show
          when={props.fullPage}
          fallback={
            <Button
              variant="quiet"
              size="sm"
              icon="gear"
              class="computer__settings"
              onClick={() => props.onBot("info")}
            >
              {t("bot.settings.title")}
            </Button>
          }
        >
          <IconButton
            icon="chevron-left"
            label={t("chat.back")}
            class="computer__back"
            onClick={props.onClose}
          />
        </Show>
        <Show
          when={props.fullPage}
          fallback={
            <IconButton
              icon="x"
              label={t("chat.sidebar.close")}
              class="computer__close"
              onClick={props.onClose}
            />
          }
        >
          <Button
            variant="quiet"
            size="sm"
            icon="gear"
            class="computer__settings"
            onClick={() => props.onBot("info")}
          >
            {t("bot.settings.title")}
          </Button>
        </Show>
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
            soloLocal={props.soloLocal}
            publicPagesEnabled={props.publicPagesEnabled}
            account={props.account}
            users={props.users}
            groups={props.groups ?? []}
            boards={props.boards ?? []}
            commands={props.commands}
            pageEvents={props.pageEvents}
            fileEvents={props.fileEvents}
            chatId={props.chatId}
            messages={props.messages}
            onLocate={props.onLocate}
          />
        </Show>
      </div>
    </aside>
  );
}
