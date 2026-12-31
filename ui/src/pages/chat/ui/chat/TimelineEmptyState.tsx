import { For, Loading, lazy, Show } from "solid-js";
import { BotAvatar, MemberPictures } from "@/entities/bot";
import { t } from "@/shared/i18n";
import { channelsEnabled } from "@/shared/lib/flags";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import { useChatView } from "./context";
import type { MessageTimelineView } from "./MessageTimeline";
import type { ChatStatusView } from "./status";
import { suggestionIcon } from "./suggestions";

const ChatModelOnboarding = lazy(() => import("./ChatModelOnboarding"));

// The empty Chat's first screen: the Bot or Group portrait, the welcome copy,
// the starter suggestions, the Channels shortcut, and the in-chat Model
// onboarding when the Bot has no usable Model yet. The stream owns the
// "New since last visit" and load-earlier surface above it.
export default function TimelineEmptyState(props: {
  view: MessageTimelineView;
  status: ChatStatusView;
  onSuggest?: (text: string) => void;
  sharedBotOwnerName: string;
  suggestions: string[];
  suggestionsLive: boolean;
  onSuggestionsBox: (element: HTMLDivElement | undefined) => void;
}) {
  const chat = useChatView();
  const unavailable = () => chat.team.chat()?.bot_usable === false;
  return (
    <Show
      when={props.view.emptyOnboarding ?? null}
      fallback={
        <div
          class={`chat__empty${chat.team.bot() && !chat.team.group() && !unavailable() ? " chat__empty--bot" : ""}`}
        >
          <Show
            when={chat.team.group()}
            fallback={
              <Show when={chat.team.bot() || unavailable()}>
                <div class="chat__empty-avatar">
                  <BotAvatar
                    name={props.status.title()}
                    size="lg"
                    picture={chat.team.bot()?.picture ?? chat.team.chat()?.bot_picture}
                    chatCue={props.view.emptyAvatarCue ?? null}
                  />
                </div>
              </Show>
            }
          >
            {(group) => (
              <div class="chat__empty-avatar">
                <MemberPictures
                  group={group()}
                  bots={chat.team.bots() ?? []}
                  users={chat.workspace.users()}
                />
              </div>
            )}
          </Show>
          {/* A Chat whose Bot left the Space keeps its pictures and the
                    notice under the stream; a "Say hello" prompt would invite a
                    Message the Chat cannot send. */}
          <Show when={!unavailable()}>
            <h2>
              {chat.team.group()
                ? t("group.empty.conversation", {
                    name: chat.team.group()?.name ?? "",
                  })
                : chat.session.conversationLoaded() && chat.team.bot()
                  ? t("chat.empty.title", { name: props.status.title() })
                  : t("chat.opening")}
            </h2>
            <Show when={chat.session.conversationLoaded() && chat.team.bot() && !chat.team.group()}>
              <p class="chat__empty-greeting">{t("chat.empty.greeting")}</p>
            </Show>
            <Show
              when={
                chat.session.conversationLoaded() &&
                chat.team.bot() &&
                !chat.team.group() &&
                chat.team.bot()?.owner !== chat.workspace.account().id
              }
            >
              <p class="chat__empty-note" data-shared-bot-privacy>
                <Icon name="lock" size="sm" />
                <span>
                  {props.sharedBotOwnerName !== ""
                    ? t("chat.empty.sharedBy", { owner: props.sharedBotOwnerName })
                    : t("chat.empty.sharedPrivate")}
                </span>
              </p>
            </Show>
            <Show
              when={
                chat.session.conversationLoaded() &&
                chat.team.bot() &&
                !chat.team.group() &&
                (chat.team.skippedTemplatePlugins()?.length ?? 0) > 0
              }
            >
              <p class="chat__empty-note" data-imported-skipped-plugins>
                {t("chat.empty.skippedPlugins", {
                  plugins: (chat.team.skippedTemplatePlugins() ?? []).join(", "),
                })}
              </p>
            </Show>
            <Show
              when={
                chat.session.conversationLoaded() &&
                chat.team.bot() &&
                !chat.team.group() &&
                props.view.justConnected
              }
            >
              <p class="chat__empty-ready" role="status">
                {t("chat.onboarding.ready")}
              </p>
            </Show>
          </Show>
          <Show
            when={
              props.onSuggest &&
              chat.team.bot() &&
              !chat.team.group() &&
              !unavailable() &&
              chat.session.conversationLoaded() &&
              chat.session.draft() === ""
            }
          >
            <div
              ref={(element) => {
                props.onSuggestionsBox(element);
              }}
              class={`chat__suggestions${props.suggestionsLive ? " chat__suggestions--live" : ""}`}
            >
              <For each={props.suggestions}>
                {(text, index) => (
                  <button
                    class="chat__suggestion"
                    type="button"
                    onClick={() => props.onSuggest?.(text)}
                  >
                    <Icon
                      name={suggestionIcon(index(), props.suggestionsLive)}
                      size="lg"
                      class="chat__suggestion-icon"
                    />
                    <span class="chat__suggestion-text">{text}</span>
                    <Icon name="arrow-up-right" size="sm" class="chat__suggestion-arrow" />
                  </button>
                )}
              </For>
            </div>
          </Show>
          <Show
            when={
              chat.session.conversationLoaded() &&
              chat.team.bot()?.primary === true &&
              chat.session.messages().length === 0 &&
              !chat.team.group() &&
              channelsEnabled(chat.workspace.featureFlags() ?? {}) &&
              chat.actions.onOpenChannels !== undefined
            }
          >
            <Button
              variant="link"
              size="sm"
              class="chat__channels-link"
              onClick={() => chat.actions.onOpenChannels?.()}
            >
              {t("channels.openChat")}
            </Button>
          </Show>
        </div>
      }
    >
      {(blocked) => (
        <Loading fallback={null}>
          <ChatModelOnboarding
            bot={blocked().bot}
            readiness={blocked().readiness}
            account={chat.workspace.account()}
            privateOwnBot={props.view.privateOwnBot === true}
            allowPersonalProviders={props.view.allowPersonalProviders === true}
            personalModelDisabled={props.view.personalModelDisabled === true}
            hasMessages={false}
            vendors={chat.workspace.vendors() ?? []}
            vendorsLoading={chat.workspace.vendorsLoading()}
            deploymentCredit={props.view.deploymentCredit ?? null}
            connectionAvailable={props.view.connectionAvailable}
            hasDeploymentModels={props.view.hasDeploymentModels === true}
            deploymentModelBlocked={props.view.deploymentModelBlocked === true}
            quotaBannerShown={props.view.quotaBannerShown === true}
            billingUrl={chat.workspace.billingUrl() ?? null}
            billingSupportUrl={props.view.billingSupportUrl ?? null}
            providerBusy={chat.workspace.providerBusy() === true}
            providerError={chat.workspace.error()}
            readFailed={chat.workspace.readFailed()}
            onRetryWorkspace={chat.workspace.onRetryWorkspace}
            onRecheckWorkspace={chat.workspace.onRecheckWorkspace}
            onConnectVendor={chat.workspace.onConnectVendor}
            onProvider={chat.workspace.onConnectProvider}
            onPreviewProvider={chat.workspace.onPreviewProvider}
            onTestProvider={chat.workspace.onTestProvider}
            onOpenModelsSettings={chat.actions.onOpenModelsSettings}
          />
        </Loading>
      )}
    </Show>
  );
}
