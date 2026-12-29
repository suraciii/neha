import type { JSX } from "@solidjs/web";
import { createMemo, createSignal, onCleanup, onSettled, Show } from "solid-js";
import type { Commands, EntityRefKind, RunSummary } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  type AudioPlaybackController,
  audioPlaybackToken,
  type CopyState,
  createCopyFeedback,
} from "@/shared/lib/interaction";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import Button from "@/shared/ui/Button";
import Icon, { type IconName } from "@/shared/ui/Icon";
import { markdownToClipboard, useEntityRefResolver } from "@/shared/ui/Markdown";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import {
  currentSpeakId,
  type SpeakFailure,
  type SpeakState,
  speakText,
  speechFailureMessageKey,
  stopSpeak,
  stopVoiceSession,
} from "@/shared/voice";
import type { ChatViewProps } from "./props";

// The stable key of one Message action. The hover controls and the bubble's
// context menu both read the same items, so the menu is only ever an
// accelerator over the visible buttons.
export type MessageActionKey =
  "reply" | "promote" | "copy" | "copyMarkdown" | "quote" | "speech" | "process";

export interface MessageActionItem {
  action: MessageActionKey;
  label: string;
  ariaLabel?: string;
  icon?: IconName;
  disabled?: boolean;
  onSelect: () => void;
}

export interface MessageActionsSource {
  text?: string;
  onQuote?: () => void;
  summary?: RunSummary | null;
  onOpenRun?: ChatViewProps["onOpenRun"];
  // The Space's command surface, read for the voice capability. A Space that
  // predates speech synthesis never shows the read-aloud control.
  commands?: Commands;
  // Opens Settings → Models so a reader with no speech Model can add one.
  onOpenModelsSettings?: () => void;
  // The single Chat's playback registry, so a header pause reaches a reading
  // that scrolled out of the stream's view.
  playback?: AudioPlaybackController;
  botId?: string;
  botName?: string;
  messageId?: string;
  conversationId?: string;
  // A User Message is plain text and copies as written. A Bot Message copies
  // its Markdown projection as rich and clean plain text together.
  plainCopy?: boolean;
}

export interface MessageActionsController {
  setRoot: (element: HTMLElement | undefined) => void;
  copyState: () => CopyState;
  copyFeedback: () => { icon: "check" | "alert"; label: string } | null;
  copyLabel: () => string;
  copyIcon: () => IconName;
  copy: () => void;
  copyMarkdown: () => void;
  text: () => string | undefined;
  summary: () => RunSummary | null | undefined;
  copyItem: () => MessageActionItem | null;
  markdownItem: () => MessageActionItem | null;
  quoteItem: () => MessageActionItem | null;
  speechItem: () => MessageActionItem | null;
  processItem: (trigger: () => HTMLElement | undefined) => MessageActionItem | null;
  textItems: () => ActionMenuItem[];
  compactItems: (trigger: () => HTMLElement | undefined) => ActionMenuItem[];
  speechVisible: () => boolean;
  speechStatus: () => "idle" | "loading" | "playing" | "failed";
  speechFailure: () => SpeakFailure | null;
  speechLabel: () => string;
  speechIcon: () => IconName;
  toggleSpeech: () => void;
  runLabel: () => string;
  runDescription: () => string;
  openRun: (trigger: HTMLElement | undefined) => void;
  canOpenModelsSettings: () => boolean;
  openModelsSettings: () => void;
}

/**
 * The one copy, read-aloud, Run, and quote controller a Message's hover
 * controls and its bubble context menu share. It owns the clipboard feedback,
 * the speech visit and playback registration exactly once per mounted Message.
 */
export function createMessageActionsController(
  props: MessageActionsSource,
): MessageActionsController {
  const entityResolver = useEntityRefResolver();
  const [root, setRootElement] = createSignal<HTMLElement | undefined>();
  const copyFeedback = createCopyFeedback();
  const feedback = createMemo(() => {
    if (copyFeedback.state() === "copied")
      return { icon: "check", label: t("chat.message.copied") } as const;
    if (copyFeedback.state() === "failed")
      return { icon: "alert", label: t("chat.message.copyFailed") } as const;
    return null;
  });
  const copyLabel = () => feedback()?.label ?? t("chat.message.copy");
  const copyIcon = (): IconName => feedback()?.icon ?? "copy";

  // The one copy action writes both a cleaned rich-text form for Word/WPS/
  // Feishu and clean plain text for WeChat; the Markdown source stays in the
  // side menu for the readers who want it.
  const copy = () => {
    const text = props.text;
    if (!text) return;
    if (props.plainCopy === true) {
      void copyFeedback.copy(text);
      return;
    }
    const resolveEntity = (kind: EntityRefKind, id: string): string | undefined => {
      const resolution = entityResolver?.lookup(id, kind);
      return resolution?.status === "resolved"
        ? resolution.entity.title.trim() || undefined
        : undefined;
    };
    const resolveBare = (id: string): string | undefined => {
      const resolution = entityResolver?.lookup(id);
      return resolution?.status === "resolved"
        ? resolution.entity.title.trim() || undefined
        : undefined;
    };
    const markdown = markdownToClipboard(text, resolveEntity, resolveBare);
    void copyFeedback.copyRich(markdown.html, markdown.plain);
  };
  const copyMarkdown = () => {
    const text = props.text;
    if (text) void copyFeedback.copy(text);
  };
  const runLabel = () => t("runDetails.viewProcess");
  const runDescription = () =>
    props.summary ? `${runLabel()} · ${actionCount(props.summary)}` : runLabel();
  function openRun(trigger: HTMLElement | undefined) {
    const summary = props.summary;
    if (!summary) return;
    const target = trigger ?? root();
    if (target) props.onOpenRun?.(summary.run, target);
  }

  // Reading a Bot Message aloud. One app-wide player holds the audio, so this
  // message's state follows the callbacks of the visit that started it and
  // whether the player still names this Message as its current source.
  const [speech, setSpeech] = createSignal<SpeakState | null>(null);
  let speechVisit = 0;
  const speechId = () => props.messageId ?? "";
  const speechCapable = () => {
    const commands = props.commands;
    if (commands && typeof commands.connectionRevision === "function") {
      commands.connectionRevision();
    }
    return typeof commands?.supportsVoiceSpeech === "function" && commands.supportsVoiceSpeech();
  };
  const speechVisible = () => props.botId !== undefined && Boolean(props.text) && speechCapable();
  const speechStatus = (): "idle" | "loading" | "playing" | "failed" => {
    const state = speech();
    if (state === null) return "idle";
    if (state.status === "loading") return "loading";
    if (state.status === "playing") {
      return currentSpeakId() === speechId() ? "playing" : "idle";
    }
    if (state.status === "failed") return "failed";
    return "idle";
  };
  const speechFailure = (): SpeakFailure | null => {
    const state = speech();
    if (state?.status !== "failed") return null;
    return state.failure ?? "network";
  };
  const speechLabel = () => {
    switch (speechStatus()) {
      case "loading":
        return t("chatActions.speech.loading");
      case "playing":
        return t("chatActions.speech.stop");
      default:
        return t("chatActions.speech.play");
    }
  };
  const speechIcon = (): IconName => {
    switch (speechStatus()) {
      case "loading":
        return "clock";
      case "playing":
        return "stop";
      case "failed":
        return "alert";
      default:
        return "play";
    }
  };
  function stopSpeech() {
    speechVisit += 1;
    setSpeech({ status: "stopped" });
    if (currentSpeakId() !== null && currentSpeakId() === speechId()) stopSpeak();
  }
  function toggleSpeech() {
    const status = speechStatus();
    if (status === "loading") return;
    if (status === "playing") {
      stopSpeech();
      return;
    }
    const text = props.text;
    if (!text || !speechVisible()) return;
    // Reading a message aloud and a live voice conversation never talk over
    // each other: starting a reading ends the voice session first.
    stopVoiceSession();
    const visit = ++speechVisit;
    setSpeech({ status: "loading" });
    speakText({
      id: speechId(),
      text,
      ...(props.botId === undefined ? {} : { botId: props.botId }),
      ...(props.messageId === undefined ? {} : { messageId: props.messageId }),
      onState: (state) => {
        if (visit !== speechVisit) return;
        setSpeech(state);
      },
    });
  }
  // Leaving the row (another Chat, a hidden stream, a removed Message) stops
  // the reading this Message started, never a reading another Message owns.
  onCleanup(() => {
    speechVisit += 1;
    if (props.botId === undefined) return;
    if (currentSpeakId() !== null && currentSpeakId() === speechId()) stopSpeak();
  });
  onSettled(() => {
    const playback = props.playback;
    if (!playback || props.botId === undefined) return;
    return playback.register({
      token: audioPlaybackToken(),
      conversation: () => props.conversationId ?? "",
      name: () => props.botName ?? t("chatActions.speech.play"),
      playing: () => speechStatus() === "playing",
      element: () => root(),
      pause: () => {
        if (currentSpeakId() !== null && currentSpeakId() === speechId()) stopSpeech();
      },
    });
  });

  const copyItem = (): MessageActionItem | null =>
    props.text
      ? {
          action: "copy",
          label: t("chat.message.copy"),
          icon: "copy",
          onSelect: copy,
        }
      : null;
  const markdownItem = (): MessageActionItem | null =>
    props.text
      ? {
          action: "copyMarkdown",
          label: t("chat.message.copyMarkdown"),
          icon: "clipboard",
          onSelect: copyMarkdown,
        }
      : null;
  const quoteItem = (): MessageActionItem | null =>
    props.onQuote
      ? {
          action: "quote",
          label: t("chat.quote.whole"),
          icon: "quote",
          onSelect: props.onQuote,
        }
      : null;
  const speechItem = (): MessageActionItem | null =>
    speechVisible()
      ? {
          action: "speech",
          label: speechLabel(),
          icon: speechIcon(),
          disabled: speechStatus() === "loading",
          onSelect: toggleSpeech,
        }
      : null;
  const processItem = (trigger: () => HTMLElement | undefined): MessageActionItem | null =>
    props.summary
      ? {
          action: "process",
          label: runDescription(),
          ariaLabel: runDescription(),
          icon: "clock",
          onSelect: () => openRun(trigger()),
        }
      : null;

  const actionMenuItem = (item: MessageActionItem | null): ActionMenuItem[] =>
    item
      ? [
          {
            label: item.label,
            ...(item.ariaLabel === undefined ? {} : { ariaLabel: item.ariaLabel }),
            ...(item.icon === undefined ? {} : { icon: item.icon }),
            ...(item.disabled === undefined ? {} : { disabled: item.disabled }),
            onSelect: item.onSelect,
          },
        ]
      : [];

  return {
    setRoot: (element) => setRootElement(element),
    copyState: copyFeedback.state,
    copyFeedback: feedback,
    copyLabel,
    copyIcon,
    copy,
    copyMarkdown,
    text: () => props.text,
    summary: () => props.summary,
    copyItem,
    markdownItem,
    quoteItem,
    speechItem,
    processItem,
    textItems: () => [...actionMenuItem(quoteItem()), ...actionMenuItem(markdownItem())],
    compactItems: (trigger) => {
      const choices: ActionMenuItem[] = [];
      if (props.text) {
        choices.push(...actionMenuItem(copyItem()));
        choices.push(...actionMenuItem(quoteItem()));
        choices.push(...actionMenuItem(markdownItem()));
      }
      choices.push(...actionMenuItem(speechItem()));
      choices.push(...actionMenuItem(processItem(trigger)));
      return choices;
    },
    speechVisible,
    speechStatus,
    speechFailure,
    speechLabel,
    speechIcon,
    toggleSpeech,
    runLabel,
    runDescription,
    openRun,
    canOpenModelsSettings: () => props.onOpenModelsSettings !== undefined,
    openModelsSettings: () => props.onOpenModelsSettings?.(),
  };
}

export interface MessageActionsProps extends MessageActionsSource {
  compact: boolean;
  // A Message row owns one controller and hands it to both its hover controls
  // and its bubble context menu. Without one, the component owns its own.
  controller?: MessageActionsController;
}

function MessageActionButton(props: {
  class: string;
  label: string;
  "data-state"?: string;
  ariaBusy?: boolean;
  ariaHasPopup?: "dialog";
  disabled?: boolean;
  onClick: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
  children: JSX.Element;
}) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.label,
    anchor,
    disabled: () => Boolean(props.disabled),
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={setAnchor}
        class={props.class}
        type="button"
        data-state={props["data-state"]}
        aria-label={props.label}
        aria-busy={props.ariaBusy ? "true" : undefined}
        aria-haspopup={props.ariaHasPopup}
        disabled={props.disabled}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClick}
      >
        {props.children}
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.label}
        onClose={tip.hide}
      />
    </>
  );
}

export function MessageActions(props: MessageActionsProps) {
  const actions = props.controller ?? createMessageActionsController(props);
  const speechFailure = () => actions.speechFailure();
  let menuTrigger: HTMLButtonElement | undefined;

  return (
    <div
      class="chat__bot-actions"
      ref={(element) => {
        actions.setRoot(element);
      }}
      data-compact={props.compact ? "true" : undefined}
      data-state={actions.copyState()}
    >
      <Show
        when={props.compact}
        fallback={
          <>
            <Show when={actions.text()}>
              <MessageActionButton
                class="chat__copy"
                label={actions.copyLabel()}
                onClick={actions.copy}
              >
                <Icon name={actions.copyIcon()} size="sm" />
              </MessageActionButton>
              <Show when={actions.speechVisible()}>
                <MessageActionButton
                  class="chat__speak"
                  data-state={actions.speechStatus()}
                  label={actions.speechLabel()}
                  ariaBusy={actions.speechStatus() === "loading"}
                  disabled={actions.speechStatus() === "loading"}
                  onClick={actions.toggleSpeech}
                >
                  <Icon name={actions.speechIcon()} size="sm" />
                </MessageActionButton>
              </Show>
              <ActionMenu
                label={t("chat.message.actions")}
                actionClass="chat__message-menu"
                items={actions.textItems()}
                onTrigger={(trigger) => {
                  menuTrigger = trigger;
                }}
              />
            </Show>
            <Show when={actions.summary()}>
              <MessageActionButton
                class="chat__run-action"
                ariaHasPopup="dialog"
                label={actions.runDescription()}
                onClick={(event) => actions.openRun(event.currentTarget)}
              >
                {actions.runLabel()}
              </MessageActionButton>
            </Show>
          </>
        }
      >
        <ActionMenu
          label={t("chat.message.actions")}
          actionClass="chat__message-menu"
          triggerIcon={actions.copyFeedback()?.icon}
          onTrigger={(trigger) => {
            menuTrigger = trigger;
          }}
          items={actions.compactItems(() => menuTrigger)}
        />
      </Show>
      <Show when={speechFailure()}>
        {(failure) => (
          <span class="chat__speak-status">
            <span role="status" aria-live="polite">
              {t(speechFailureMessageKey(failure()))}
            </span>
            <Show when={failure() === "no-model" && actions.canOpenModelsSettings()}>
              <Button variant="link" size="sm" onClick={() => actions.openModelsSettings()}>
                {t("chatActions.speech.openModels")}
              </Button>
            </Show>
          </span>
        )}
      </Show>
      <span class="sr-only" role="status" aria-live="polite">
        {actions.copyFeedback()?.label ??
          (actions.speechStatus() === "loading" ? t("chatActions.speech.loading") : "")}
      </span>
    </div>
  );
}

function actionCount(summary: RunSummary) {
  const count = summary.action_count;
  return t(count === 1 ? "runSummary.line.one" : "runSummary.line", { count });
}

export interface MessageBubbleMenuFacts {
  grouped: boolean;
  bot: boolean;
  root: boolean;
  hasTask: boolean;
  canPost: boolean;
  canTrackFromChat?: boolean;
  hideReply: boolean;
  author: string;
  reply: () => void;
  promote: () => void;
  runTrigger: () => HTMLElement | undefined;
}

// The actions one Message bubble offers on right-click. A one-to-one User
// Message only opens a menu when tracking as a Task is available alongside
// copy; a Group or Thread bubble replies, tracks its root as a Task, and
// copies; a Bot Message adds its Markdown source, a one-to-one quote,
// read-aloud, and Run details when each is available.
export function messageBubbleMenuItems(
  facts: MessageBubbleMenuFacts,
  actions: MessageActionsController,
): MessageActionItem[] {
  if (!facts.grouped && !facts.bot && !facts.canTrackFromChat) return [];
  const items: MessageActionItem[] = [];
  if (facts.grouped) {
    if (!facts.hideReply) {
      items.push({
        action: "reply",
        label: t("group.reply.to", { name: facts.author }),
        icon: "message",
        onSelect: facts.reply,
      });
    }
    if (facts.root && !facts.hasTask && facts.canPost) {
      items.push({
        action: "promote",
        label: t("task.promote"),
        icon: "kanban",
        onSelect: facts.promote,
      });
    }
  } else if (facts.canTrackFromChat) {
    items.push({
      action: "promote",
      label: t("task.promote"),
      icon: "kanban",
      onSelect: facts.promote,
    });
  }
  pushItem(items, actions.copyItem());
  if (facts.bot) {
    pushItem(items, actions.markdownItem());
    if (!facts.grouped) pushItem(items, actions.quoteItem());
    pushItem(items, actions.speechItem());
    pushItem(items, actions.processItem(facts.runTrigger));
  }
  return items;
}

function pushItem(items: MessageActionItem[], item: MessageActionItem | null): void {
  if (item !== null) items.push(item);
}
