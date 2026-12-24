import type { JSX } from "@solidjs/web";
import { createSignal, For, Show } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { Account, BoardView, Bot, Commands, Group, Message, User } from "@/shared/api";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import TabBar, { Tab, TabPanel } from "@/shared/ui/TabBar";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import type { LibraryOrigin } from "../model/libraryOrigin";
import type { BotPanelEntry, BotPanelIntent } from "../model/panels";
import BotLibrary from "./BotLibrary";

const tabs = ["activity", "library"] as const;

export type SidebarTab = (typeof tabs)[number];

// The Bot's picture is the owner's way into the picture chooser, and the name's
// pencil into the reading page's identity editor. Both are one-time requests:
// the page they open decides whether the settings it needs are ready, so the
// sidebar never reads a settings snapshot or writes one itself.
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
  // `intent` names the editing state the settings home should open in, once.
  onBot: (tab: BotPanelEntry, intent?: BotPanelIntent) => void;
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
  // Only the owner edits the picture, changes the name, or opens the Share
  // sheet. A reader shared the Bot still reads the same page.
  const isOwner = () => props.bot.owner === props.account.id;
  const [pictureAnchor, setPictureAnchor] = createSignal<HTMLButtonElement>();
  const pictureTip = useTooltip({
    content: () => t("bot.settings.picture"),
    anchor: pictureAnchor,
    describe: () => false,
    keyboardFocusOnly: true,
  });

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
            <IconButton
              icon="gear"
              label={t("bot.settings.title")}
              class="computer__settings"
              onClick={() => props.onBot("info")}
            />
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
          <IconButton
            icon="gear"
            label={t("bot.settings.title")}
            class="computer__settings"
            onClick={() => props.onBot("info")}
          />
        </Show>
        <div class="computer__identity" data-bot-profile>
          <Show
            when={isOwner()}
            fallback={<BotAvatar name={props.bot.name} size="xl" picture={props.bot.picture} />}
          >
            <button
              ref={setPictureAnchor}
              type="button"
              class="computer__avatar-button"
              data-bot-profile-picture
              aria-label={t("bot.settings.picture")}
              onMouseEnter={pictureTip.onMouseEnter}
              onMouseLeave={pictureTip.onMouseLeave}
              onPointerDown={pictureTip.onPointerDown}
              onFocus={pictureTip.onFocusIn}
              onBlur={pictureTip.onFocusOut}
              onClick={() => props.onBot("info", "picture")}
            >
              <BotAvatar name={props.bot.name} size="xl" picture={props.bot.picture} />
              <span class="computer__avatar-veil" aria-hidden="true">
                <Icon name="edit" size="sm" />
              </span>
            </button>
          </Show>
          <div class="computer__name-row">
            <span class="computer__name-space" aria-hidden="true" />
            <h2 class="computer__bot-name" title={props.bot.name}>
              {props.bot.name}
            </h2>
            <Show when={isOwner()} fallback={<span class="computer__name-space" />}>
              <IconButton
                icon="edit"
                size="sm"
                label={t("bot.settings.identity.edit")}
                class="computer__name-edit"
                data-bot-profile-edit
                onClick={() => props.onBot("info", "identity")}
              />
            </Show>
          </div>
        </div>
      </header>
      <TooltipPopover
        anchor={pictureAnchor()}
        open={pictureTip.open()}
        tooltipId={pictureTip.tooltipId}
        content={t("bot.settings.picture")}
        onClose={pictureTip.hide}
      />
      <TabBar class="computer__tabs" label={t("bot.tabs")}>
        <For each={tabs}>
          {(name) => (
            <Tab
              id={`sidebar-${name}`}
              controls={`sidebar-panel-${name}`}
              selected={props.tab === name}
              onClick={() => select(name)}
            >
              {t(`bot.tab.${name}`)}
            </Tab>
          )}
        </For>
      </TabBar>
      <TabPanel
        id="sidebar-panel-activity"
        labelledBy="sidebar-activity"
        hidden={props.tab !== "activity"}
      >
        {props.children}
      </TabPanel>
      <TabPanel
        id="sidebar-panel-library"
        labelledBy="sidebar-library"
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
      </TabPanel>
    </aside>
  );
}
