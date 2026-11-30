// The chat page's surface: the ChatViews the page keeps mounted, the Computer
// panel a wide viewport adds, and the setup surface a Space without a Bot
// shows. The app shell renders it inside the signed-in frame and keeps the
// connection, the route and the effects that decide what it shows.
import type { Accessor, Setter } from "solid-js";
import { For, Show } from "solid-js";
import SetupView from "@/components/SetupView";
import type {
  Account,
  Approval,
  Bot,
  ChatStatus,
  Model,
  Provider,
  RunActivity,
  RunWait,
  SendOutcome,
  VaultRequest,
} from "@/shared/api/wire";
import { t } from "@/shared/i18n";
import type { ChatPane, FrozenChat } from "../model/panes";
import { type ChatSetter, type ChatState, setDraft } from "../model/store";
import ChatView from "./ChatView";
import ComputerPanel from "./ComputerPanel";

export interface ChatPageProps {
  // The signed-in account and the shell values the setup surface reads.
  account: Accessor<Account>;
  shell: { providers: Provider[]; models: Model[]; busy: boolean };
  // The chat page's own state and setter; the page writes through them.
  chat: ChatState;
  setChat: ChatSetter;
  // What the app shell's route says about the surface on screen.
  showManage: Accessor<boolean>;
  libraryView: Accessor<boolean>;
  showChat: Accessor<boolean>;
  chatSurface: Accessor<boolean>;
  needsSetup: Accessor<boolean>;
  // The mounted ChatViews and the values a leaving view keeps.
  panes: Accessor<ChatPane[]>;
  leavingChat: Accessor<{ id: string; frozen: FrozenChat } | null>;
  chatStatus: Accessor<ChatStatus>;
  canStop: Accessor<boolean>;
  busyChat: Accessor<boolean>;
  activity: Accessor<RunActivity | null>;
  stoppedActivity: Accessor<RunActivity | null>;
  shownActivity: Accessor<RunActivity | null>;
  expiredApprovals: Accessor<Record<string, boolean>>;
  waitingOf: Accessor<RunWait | null>;
  waitingRunOf: Accessor<string | null>;
  errorText: Accessor<string | null>;
  // The keyboard and the screen surface.
  focus: Accessor<string | null>;
  focusMessage: Accessor<string | null>;
  setFocus: Setter<string | null>;
  setFocusMessage: Setter<string | null>;
  screenOpen: Accessor<boolean>;
  takeoverClaim: Accessor<boolean>;
  setScreenOpen: Setter<boolean>;
  setTakeoverClaim: Setter<boolean>;
  // The viewport the shell reads for the phone and the third column.
  isMobile: Accessor<boolean>;
  isWide: Accessor<boolean>;
  // The user actions the surface starts.
  sendMessage: (text: string, file: File | null) => Promise<SendOutcome>;
  stopRun: () => Promise<void>;
  decideApproval: (approval: Approval, allow: boolean, lasting: boolean) => Promise<void>;
  saveCredential: (request: VaultRequest, value: string) => Promise<void>;
  declineCredential: (request: VaultRequest) => Promise<void>;
  allowAllApprovals: (cards: Approval[]) => Promise<void>;
  decideTakeover: (run: string, takeControl: boolean) => Promise<void>;
  closeChat: () => void;
  openBotPanel: (bot: Bot) => void;
  finishChatRetire: (id: string) => void;
  connectProvider: (input: {
    baseUrl: string;
    apiKey: string;
    model: string;
    contextLimit: number;
    maxOutput: number;
  }) => Promise<void>;
  createBot: (name: string, computer?: string) => Promise<string | null>;
}

export default function ChatPage(props: ChatPageProps) {
  const {
    account,
    shell,
    chat,
    setChat,
    showManage,
    libraryView,
    showChat,
    chatSurface,
    needsSetup,
    panes,
    leavingChat,
    chatStatus,
    canStop,
    busyChat,
    activity,
    stoppedActivity,
    shownActivity,
    expiredApprovals,
    waitingOf,
    waitingRunOf,
    errorText,
    focus,
    focusMessage,
    setFocus,
    setFocusMessage,
    screenOpen,
    takeoverClaim,
    setScreenOpen,
    setTakeoverClaim,
    isMobile,
    isWide,
    sendMessage,
    stopRun,
    decideApproval,
    saveCredential,
    declineCredential,
    allowAllApprovals,
    decideTakeover,
    closeChat,
    openBotPanel,
    finishChatRetire,
    connectProvider,
    createBot,
  } = props;

  return (
    <Show when={!showManage() && !libraryView()}>
      <For each={panes()}>
        {(pane) => {
          // The values a view renders while it is leaving. The page's
          // own fields have already moved to the Chat on screen, so
          // the leaving view must read only what it showed before.
          const frozen = () => {
            const leaving = leavingChat();
            return leaving !== null && leaving.id === pane.id ? leaving.frozen : null;
          };
          const retiring = () => frozen() !== null;
          // One value the view renders: the page's live state while
          // the Chat is on screen, the frozen copy once it leaves.
          const shown = <T,>(live: () => T, fromFrozen: (values: FrozenChat) => T): (() => T) => {
            return () => {
              const values = frozen();
              return values === null ? live() : fromFrozen(values);
            };
          };
          const bot = shown(
            () => chat.activeBot,
            (values) => values.bot,
          );
          const computer = shown(
            () => chat.activeComputer,
            (values) => values.computer,
          );
          const messages = shown(
            () => chat.messages,
            (values) => values.messages,
          );
          const files = shown(
            () => chat.files,
            (values) => values.files,
          );
          const approvals = shown(
            () => chat.approvals,
            (values) => values.approvals,
          );
          const credentials = shown(
            () => chat.credentials,
            (values) => values.credentials,
          );
          const submitting = shown(
            () => chat.submitting,
            (values) => values.submitting,
          );
          const stopping = shown(
            () => chat.stopping,
            (values) => values.stopping,
          );
          const stoppable = shown(
            () => canStop(),
            (values) => values.canStop,
          );
          const status = shown(
            () => chatStatus(),
            (values) => values.status,
          );
          const queue = shown(
            () => chat.queue,
            (values) => values.queue,
          );
          const busy = shown(
            () => busyChat(),
            (values) => values.busy,
          );
          const activity = shown(
            () => shownActivity(),
            (values) => values.activity,
          );
          const stopped = shown(
            () => stoppedActivity(),
            (values) => values.stopped,
          );
          const deciding = shown(
            () => chat.deciding,
            (values) => values.deciding,
          );
          const answering = shown(
            () => chat.answering,
            (values) => values.answering,
          );
          const expired = shown(
            () => expiredApprovals(),
            (values) => values.expired,
          );
          const waiting = shown(
            () => waitingOf(),
            (values) => values.waiting,
          );
          const waitingRun = shown(
            () => waitingRunOf(),
            (values) => values.waitingRun,
          );
          const takeoverPending = shown(
            () => chat.takeover !== null,
            (values) => values.takeoverPending,
          );
          const error = shown(
            () => errorText(),
            (values) => values.error,
          );
          const paneFocus = shown(
            () => focus(),
            () => null,
          );
          const paneMessage = shown(
            () => focusMessage(),
            () => null,
          );
          return (
            <div
              class={retiring() ? "chat-pane chat-pane--retiring" : "chat-pane"}
              aria-hidden={retiring() ? "true" : undefined}
            >
              <ChatView
                account={account()}
                bot={bot()}
                computer={computer()}
                messages={messages()}
                files={files()}
                approvals={approvals()}
                credentials={credentials()}
                expired={expired()}
                submitting={submitting()}
                stopping={stopping()}
                status={status()}
                queue={queue()}
                busy={busy()}
                canStop={stoppable()}
                onStop={() => {
                  if (!retiring()) void stopRun();
                }}
                activity={activity()}
                stopped={stopped()}
                focus={paneFocus()}
                focusMessage={paneMessage()}
                onFocused={() => {
                  if (retiring()) return;
                  setFocus(null);
                  setFocusMessage(null);
                }}
                deciding={deciding()}
                answering={answering()}
                error={error()}
                draft={chat.drafts[pane.id] ?? ""}
                edits={chat.draftEdits[pane.id] ?? 0}
                onDraft={(text) => setDraft(setChat, pane.id, text)}
                onEdit={(text) => setDraft(setChat, pane.id, text, true)}
                onSend={(text, file) =>
                  retiring() ? Promise.resolve("failed") : sendMessage(text, file)
                }
                onDecide={(approval, allow, lasting) => {
                  if (!retiring()) decideApproval(approval, allow, lasting);
                }}
                onSaveCredential={(request, value) => {
                  if (!retiring()) void saveCredential(request, value);
                }}
                onDeclineCredential={(request) => {
                  if (!retiring()) void declineCredential(request);
                }}
                onAllowAll={(cards) => {
                  if (!retiring()) void allowAllApprovals(cards);
                }}
                waiting={waiting()}
                waitingRun={waitingRun()}
                takeoverPending={takeoverPending()}
                onTakeover={(run, takeControl) => {
                  if (!retiring()) decideTakeover(run, takeControl);
                }}
                screenOpen={screenOpen()}
                claim={takeoverClaim()}
                onClaimed={() => setTakeoverClaim(false)}
                onScreenToggle={() => {
                  setScreenOpen(!screenOpen());
                  setTakeoverClaim(false);
                }}
                onBack={() => {
                  if (!retiring()) closeChat();
                }}
                onBot={() => {
                  const shown = bot();
                  if (!retiring() && shown !== null) openBotPanel(shown);
                }}
                retiring={retiring()}
                onRetired={() => finishChatRetire(pane.id)}
                mobile={isMobile()}
              />
            </div>
          );
        }}
      </For>
      {/* The Chat's Computer panel: the third column a wide
            viewport adds beside the roster and the conversation. It
            shows the visible Chat's Computer and work, and its
            placeholder says what the client does not show yet. */}
      <Show when={chatSurface() && isWide()}>
        <ComputerPanel
          bot={chat.activeBot}
          computer={chat.activeComputer}
          status={chatStatus()}
          activity={activity()}
        />
      </Show>
      <Show when={!showChat()}>
        <Show
          when={needsSetup()}
          fallback={
            <div class="select-chat">
              <h2>{t("select.title")}</h2>
            </div>
          }
        >
          <SetupView
            account={account()}
            providers={shell.providers}
            models={shell.models}
            bots={chat.bots}
            busy={shell.busy}
            error={errorText()}
            onProvider={(input) => void connectProvider(input)}
            onBot={(name) => void createBot(name)}
          />
        </Show>
      </Show>
    </Show>
  );
}
