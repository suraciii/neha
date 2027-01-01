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
import type { MessageCodeBlock } from "./messageText";
import { isInReadableViewport } from "./readableViewport";

export type MessageActionKey =
  "reply" | "promote" | "copy" | "copyMarkdown" | "copyCode" | "quote" | "speech" | "process";

export interface MessageActionItem {
  action: MessageActionKey;
  label: string;
  ariaLabel?: string;
  icon?: IconName;
  iconEnd?: IconName;
  ariaHasPopup?: "dialog" | "menu";
  disabled?: boolean;
  onSelect: () => void;
}

export interface MessageActionsSource {
  text?: string;
  // The first code block's raw text when this Message carries one.
  codeText?: string | null;
  onQuote?: () => void;
  summary?: RunSummary | null;
  onOpenRun?: (run: string, trigger: HTMLElement, focusAction?: string) => void;
  // The Space's command surface, read for the voice capability. A Space that
  // predates speech synthesis never shows the read-aloud control.
  commands?: Commands;
  onOpenModelsSettings?: () => void;
  playback?: AudioPlaybackController;
  // The Message's stable article or delivery block, used by the header's
  // off-screen playback pause. Coordinates are read when playback starts, not
  // when the controller mounts.
  playbackElement?: () => HTMLElement | undefined;
  // A touch Sheet reports a successful copy as one quiet receipt visually;
  // the existing polite status still carries the single announcement.
  onCopyReceipt?: (kind: "copy" | "copyMarkdown" | "copyCode") => void;
  botId?: string;
  botName?: string;
  messageId?: string;
  conversationId?: string;
  plainCopy?: boolean;
}

export type CopyActionKind = "copy" | "copyMarkdown" | "copyCode";
export type CopyActionOrigin = "button" | "menu" | "sheet" | "context";
export interface CopyFeedbackState {
  icon: "check" | "alert";
  label: string;
}

export interface MessageActionsController {
  setRoot: (element: HTMLElement | undefined) => void;
  copyState: () => CopyState;
  copyFeedback: () => CopyFeedbackState | null;
  buttonCopyFeedback: () => CopyFeedbackState | null;
  menuCopyFeedback: () => CopyFeedbackState | null;
  copyLabel: () => string;
  copyIcon: () => IconName;
  copy: () => void;
  copyMarkdown: () => void;
  copyCode: () => void;
  retryCopy: () => void;
  text: () => string | undefined;
  codeText: () => string | null;
  summary: () => RunSummary | null | undefined;
  copyItem: (origin?: CopyActionOrigin) => MessageActionItem | null;
  markdownItem: (origin?: CopyActionOrigin) => MessageActionItem | null;
  codeItem: (origin?: CopyActionOrigin, block?: MessageCodeBlock) => MessageActionItem | null;
  quoteItem: () => MessageActionItem | null;
  speechItem: () => MessageActionItem | null;
  processItem: (trigger: () => HTMLElement | undefined) => MessageActionItem | null;
  // The desktop wide menu and narrow menu (copy prepended) in their own order.
  textItems: (trigger?: () => HTMLElement | undefined) => ActionMenuItem[];
  desktopItems: (narrow: boolean, trigger: () => HTMLElement | undefined) => ActionMenuItem[];
  hasDesktopActions: (narrow: boolean) => boolean;
  // The mobile Sheet's quick row and secondary page.
  sheetQuickItems: () => MessageActionItem[];
  sheetMoreItems: (trigger: () => HTMLElement | undefined) => MessageActionItem[];
  // The compact and wide Group Thread toolbar menus.
  compactItems: (trigger: () => HTMLElement | undefined) => ActionMenuItem[];
  groupTextItems: (trigger?: () => HTMLElement | undefined) => ActionMenuItem[];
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

export interface MessageActionsControllerOptions {
  // The main streams keep a failed copy until Retry or the next action. A
  // Thread keeps its own transient toolbar feedback, without floating notices.
  surface?: "dm" | "group" | "thread";
}

/**
 * The one copy, read-aloud, Run, and quote controller a Message's hover
 * controls, its menus, and its touch Sheet share. It owns the clipboard
 * feedback, the speech visit and playback registration exactly once per
 * mounted Message.
 */
export function createMessageActionsController(
  props: MessageActionsSource,
  options: MessageActionsControllerOptions = {},
): MessageActionsController {
  const entityResolver = useEntityRefResolver();
  const [root, setRootElement] = createSignal<HTMLElement | undefined>();
  const copyFeedback = createCopyFeedback({
    resetOnFail: options.surface === "thread",
    onResult: (outcome) => {
      if (!lastCopy) return;
      const target = feedbackTargetFor(lastCopy.origin, lastCopy.kind);
      setFeedbackTarget(target);
      if (outcome === "copied" && target === "receipt") props.onCopyReceipt?.(lastCopy.kind);
    },
  });
  const [copyKind, setCopyKind] = createSignal<CopyActionKind>("copy");
  // One key or one receipt owns the result. Resolve at settlement, including
  // on Retry: the reader may have scrolled or the byline may have folded.
  const [feedbackTarget, setFeedbackTarget] = createSignal<"button" | "menu" | "receipt">(
    "receipt",
  );
  const feedback = createMemo<CopyFeedbackState | null>(() => {
    if (copyFeedback.state() === "copied") {
      const label =
        copyKind() === "copyCode"
          ? t("chat.message.copiedCode")
          : copyKind() === "copyMarkdown"
            ? t("chat.message.copiedMarkdown")
            : t("chat.message.copied");
      return { icon: "check", label };
    }
    if (copyFeedback.state() === "failed")
      return { icon: "alert", label: t("chat.message.copyFailed") };
    return null;
  });
  const buttonCopyFeedback = () => (feedbackTarget() === "button" ? feedback() : null);
  const menuCopyFeedback = () => (feedbackTarget() === "menu" ? feedback() : null);
  const copyLabel = () => buttonCopyFeedback()?.label ?? t("chat.message.copy");
  const copyIcon = (): IconName => buttonCopyFeedback()?.icon ?? "copy";

  let lastCopy: {
    origin: CopyActionOrigin;
    kind: CopyActionKind;
    run: () => Promise<"copied" | "failed" | "cancelled">;
  } | null = null;

  function feedbackTargetFor(
    origin: CopyActionOrigin,
    kind: CopyActionKind,
  ): "button" | "menu" | "receipt" {
    if (origin === "sheet") return "receipt";
    if (origin !== "context" && options.surface !== "group") return origin;
    const host = root();
    const find = (selector: string) =>
      host?.matches(selector) ? host : host?.querySelector<HTMLElement>(selector);
    // A Group's direct Copy key owns both plain text and Markdown. A folded
    // byline or continuation only has More; a one-to-one Markdown action
    // stays on More even when Copy is present.
    const copyKey =
      kind === "copy" || options.surface === "group" ? find(".chat__copy, .chat__turn-copy") : null;
    const key = copyKey ?? find(".chat__message-menu, .chat__continued-menu");
    if (options.surface !== "thread" && !isInReadableViewport(key)) return "receipt";
    return copyKey ? "button" : "menu";
  }

  function invokeCopy(
    origin: CopyActionOrigin,
    kind: CopyActionKind,
    run: () => Promise<"copied" | "failed" | "cancelled">,
  ): void {
    setCopyKind(kind);
    lastCopy = { origin, kind, run };
    void run();
  }

  function retryCopy(): void {
    void lastCopy?.run();
  }

  function copyWithOrigin(origin: CopyActionOrigin): void {
    const text = props.text;
    if (!text) return;
    if (props.plainCopy === true) {
      invokeCopy(origin, "copy", () => copyFeedback.copy(text));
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
    invokeCopy(origin, "copy", () => copyFeedback.copyRich(markdown.html, markdown.plain));
  }
  const copy = () => copyWithOrigin("button");
  const copyMarkdownWithOrigin = (origin: CopyActionOrigin) => {
    const text = props.text;
    if (!text) return;
    const write = () => copyFeedback.copy(text);
    invokeCopy(origin, "copyMarkdown", write);
  };
  const copyMarkdown = () => copyMarkdownWithOrigin("menu");
  const codeText = () => props.codeText ?? null;
  const copyCodeWithOrigin = (origin: CopyActionOrigin, code = codeText()) => {
    if (code === null) return;
    const write = () => copyFeedback.copy(code);
    invokeCopy(origin, "copyCode", write);
  };
  const copyCode = () => copyCodeWithOrigin("menu");
  const runLabel = () => t("runDetails.viewProcess");
  const runDescription = () =>
    props.summary ? `${runLabel()} · ${actionCount(props.summary)}` : runLabel();
  function openRun(trigger: HTMLElement | undefined) {
    const summary = props.summary;
    if (!summary) return;
    const target = trigger ?? root();
    if (target) props.onOpenRun?.(summary.run, target);
  }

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
        return "volume";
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
      element: () => props.playbackElement?.() ?? root(),
      pause: () => {
        if (currentSpeakId() !== null && currentSpeakId() === speechId()) stopSpeech();
      },
    });
  });

  const copyItem = (origin: CopyActionOrigin = "menu"): MessageActionItem | null =>
    props.text
      ? {
          action: "copy",
          label: t("chat.message.copy"),
          icon: "copy",
          onSelect: () => copyWithOrigin(origin),
        }
      : null;
  const markdownItem = (origin: CopyActionOrigin = "menu"): MessageActionItem | null =>
    props.text
      ? {
          action: "copyMarkdown",
          label: t("chat.message.copyMarkdown"),
          icon: "clipboard",
          onSelect: () => copyMarkdownWithOrigin(origin),
        }
      : null;
  const codeItem = (
    origin: CopyActionOrigin = "menu",
    block?: MessageCodeBlock,
  ): MessageActionItem | null => {
    const code = block?.text ?? codeText();
    return code !== null
      ? {
          action: "copyCode",
          label: block?.label
            ? `${t("chat.markdown.copyCode")} · ${block.label}`
            : t("chat.markdown.copyCode"),
          icon: "copy",
          onSelect: () => copyCodeWithOrigin(origin, code),
        }
      : null;
  };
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
          ariaHasPopup: "dialog",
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
            ...(item.iconEnd === undefined ? {} : { iconEnd: item.iconEnd }),
            ...(item.ariaHasPopup === undefined ? {} : { ariaHasPopup: item.ariaHasPopup }),
            ...(item.disabled === undefined ? {} : { disabled: item.disabled }),
            onSelect: item.onSelect,
          },
        ]
      : [];

  const itemsOf = (items: (MessageActionItem | null)[]): ActionMenuItem[] =>
    items.flatMap((item) => actionMenuItem(item));

  const textItems = (trigger?: () => HTMLElement | undefined): ActionMenuItem[] =>
    itemsOf([speechItem(), quoteItem(), markdownItem(), processItem(trigger ?? (() => root()))]);

  const desktopItems = (
    narrow: boolean,
    trigger: () => HTMLElement | undefined,
  ): ActionMenuItem[] =>
    itemsOf([
      narrow ? copyItem("menu") : null,
      speechItem(),
      quoteItem(),
      markdownItem("menu"),
      processItem(trigger),
    ]);

  const groupTextItems = (_trigger?: () => HTMLElement | undefined): ActionMenuItem[] =>
    itemsOf([quoteItem(), markdownItem()]);

  const compactItems = (trigger: () => HTMLElement | undefined): ActionMenuItem[] => {
    const choices: ActionMenuItem[] = [];
    if (props.text) {
      choices.push(...actionMenuItem(copyItem("menu")));
      choices.push(...actionMenuItem(quoteItem()));
      choices.push(...actionMenuItem(markdownItem("menu")));
    }
    choices.push(...actionMenuItem(speechItem()));
    choices.push(...actionMenuItem(processItem(trigger)));
    return choices;
  };

  const sheetQuickItems = (): MessageActionItem[] => {
    const items: MessageActionItem[] = [];
    const copyChoice = copyItem("sheet");
    if (copyChoice) items.push({ ...copyChoice, label: t("chat.message.copyShort") });
    const quote = quoteItem();
    if (quote) items.push({ ...quote, label: t("chat.quote.take") });
    const speechChoice = speechItem();
    if (speechChoice) {
      const shortLabel =
        speechStatus() === "playing" ? t("chatActions.speech.stopShort") : speechChoice.label;
      items.push({ ...speechChoice, label: shortLabel });
    }
    return items;
  };

  const sheetMoreItems = (trigger: () => HTMLElement | undefined): MessageActionItem[] => {
    if (props.botId === undefined) return [];
    const items: (MessageActionItem | null)[] = [
      codeItem("sheet"),
      markdownItem("sheet"),
      processItem(trigger),
    ];
    return items.filter((item): item is MessageActionItem => item !== null);
  };

  return {
    setRoot: (element) => setRootElement(element),
    copyState: copyFeedback.state,
    copyFeedback: feedback,
    buttonCopyFeedback,
    menuCopyFeedback,
    copyLabel,
    copyIcon,
    copy,
    copyMarkdown,
    copyCode,
    retryCopy,
    text: () => props.text,
    codeText,
    summary: () => props.summary,
    copyItem,
    markdownItem,
    codeItem,
    quoteItem,
    speechItem,
    processItem,
    textItems,
    desktopItems,
    hasDesktopActions: (narrow) => desktopItems(narrow, () => undefined).length > 0,
    sheetQuickItems,
    sheetMoreItems,
    compactItems,
    groupTextItems,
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
  // Group Threads use the inline toolbar. The Group main stream instead
  // renders GroupBylineActions. One-to-one Chats use the last delivery anchor.
  variant?: "dm" | "group";
  // Legacy callers used `compact` for the group's touch menu; the DM surface
  // maps it to the narrow column when `narrow` is absent.
  compact?: boolean;
  // Whether a one-to-one desktop column is too narrow to show Copy beside the
  // menu trigger (<640px container).
  narrow?: boolean;
  // Whether this component renders its own status rows. The timeline places
  // them after the Message content so a failure grows the turn without moving
  // the zero-height anchor.
  showStatus?: boolean;
  // Whether this Message's touch Sheet is open, for the desktop menu trigger's
  // aria-expanded when a finger opened the same Sheet.
  sheetOpen?: boolean;
  controller?: MessageActionsController;
}

function MessageActionButton(props: {
  class: string;
  label: string;
  icon?: IconName;
  "data-state"?: string;
  ariaBusy?: boolean;
  ariaHasPopup?: "dialog" | "menu";
  ariaExpanded?: boolean;
  disabled?: boolean;
  preferAbove?: boolean;
  triggerRef?: (element: HTMLButtonElement) => void;
  onClick: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
  children?: JSX.Element;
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
        ref={(element) => {
          setAnchor(element);
          props.triggerRef?.(element);
        }}
        class={props.class}
        type="button"
        data-state={props["data-state"]}
        aria-label={props.label}
        aria-busy={props.ariaBusy ? "true" : undefined}
        aria-haspopup={props.ariaHasPopup}
        aria-expanded={
          props.ariaExpanded === undefined ? undefined : props.ariaExpanded ? "true" : "false"
        }
        disabled={props.disabled}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClick}
      >
        {props.children ?? (props.icon === undefined ? null : <Icon name={props.icon} size="sm" />)}
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.label}
        preferAbove={props.preferAbove}
        onClose={tip.hide}
      />
    </>
  );
}

export function MessageActionStatus(props: {
  controller: MessageActionsController;
  class?: string;
  announce?: boolean;
  messageId?: string;
  // A Thread reports a transient failure through its toolbar's live status.
  // In either main stream only the persistent inline alert announces failure.
  thread?: boolean;
}) {
  const actions = () => props.controller;
  const speechFailure = () => actions().speechFailure();
  return (
    <div class={["chat__action-status", props.class ?? ""].filter(Boolean).join(" ")}>
      <Show when={!props.thread && actions().copyState() === "failed"}>
        <div class="chat__copy-failure" role="alert" data-copy-failure-inline={props.messageId}>
          <Icon name="alert" size="sm" />
          <span>{t("chat.message.copyFailedDetail")}</span>
          <Button
            variant="link"
            size="sm"
            class="chat__copy-failure-retry"
            onClick={() => actions().retryCopy()}
          >
            {t("chat.message.retry")}
          </Button>
        </div>
      </Show>
      <Show when={speechFailure()}>
        {(failure) => (
          <span class="chat__speak-status">
            <span role="status" aria-live="polite">
              {t(speechFailureMessageKey(failure()))}
            </span>
            <Show when={failure() === "no-model" && actions().canOpenModelsSettings()}>
              <Button variant="link" size="sm" onClick={() => actions().openModelsSettings()}>
                {t("chatActions.speech.openModels")}
              </Button>
            </Show>
          </span>
        )}
      </Show>
      <Show when={props.announce !== false}>
        <span class="sr-only" role="status" aria-live="polite">
          {props.thread
            ? (actions().copyFeedback()?.label ??
              (actions().speechStatus() === "loading" ? t("chatActions.speech.loading") : ""))
            : actions().copyState() === "copied"
              ? (actions().copyFeedback()?.label ?? t("chat.message.copied"))
              : actions().speechStatus() === "loading"
                ? t("chatActions.speech.loading")
                : ""}
        </span>
      </Show>
    </div>
  );
}

function DmMessageActions(props: {
  source: MessageActionsProps;
  actions: MessageActionsController;
}) {
  const actions = props.actions;
  const narrow = () => props.source.narrow === true || props.source.compact === true;
  let menuTrigger: HTMLButtonElement | undefined;
  const items = () => actions.desktopItems(narrow(), () => menuTrigger);
  const hasActions = () => actions.hasDesktopActions(narrow());
  const showStatus = () => props.source.showStatus !== false;
  // A narrow column has no visible Copy key; its menu key carries the
  // context menu's Copy feedback too so no copy result is left invisible.
  const menuFeedback = () =>
    actions.menuCopyFeedback() ?? (narrow() ? actions.buttonCopyFeedback() : null);
  const triggerIcon = (): IconName | undefined => {
    if (menuFeedback()) return menuFeedback()?.icon;
    return actions.speechStatus() === "loading" ? "clock" : undefined;
  };
  return (
    <Show when={hasActions() || showStatus()}>
      <div class="chat__answer-footer">
        <Show when={hasActions()}>
          <div
            class="chat__bot-actions chat__bot-actions--dm"
            ref={(element) => actions.setRoot(element)}
            data-state={actions.copyState()}
            data-speech-state={actions.speechStatus()}
            data-narrow={narrow() ? "true" : undefined}
          >
            <Show when={!narrow() && actions.text()}>
              <MessageActionButton
                class="chat__copy"
                data-state={actions.buttonCopyFeedback() ? actions.copyState() : undefined}
                label={actions.copyLabel()}
                onClick={actions.copy}
              >
                <Icon name={actions.copyIcon()} size="sm" />
              </MessageActionButton>
            </Show>
            <Show when={items().length > 0}>
              <ActionMenu
                label={t("chat.message.actions")}
                actionClass="chat__message-menu"
                items={items()}
                triggerIcon={triggerIcon()}
                triggerState={menuFeedback() ? actions.copyState() : undefined}
                triggerBusy={actions.speechStatus() === "loading"}
                minWidth={224}
                maxWidth={224}
                boundary={() => menuTrigger?.closest(".chat") ?? null}
                expanded={props.source.sheetOpen === true}
                onTrigger={(trigger) => {
                  menuTrigger = trigger;
                }}
              />
            </Show>
          </div>
        </Show>
        <Show when={showStatus()}>
          <MessageActionStatus controller={actions} />
        </Show>
      </div>
    </Show>
  );
}

function GroupMessageActions(props: {
  source: MessageActionsProps;
  actions: MessageActionsController;
}) {
  const actions = props.actions;
  let menuTrigger: HTMLButtonElement | undefined;
  return (
    <div
      class="chat__bot-actions"
      ref={(element) => {
        actions.setRoot(element);
      }}
      data-compact={props.source.compact ? "true" : undefined}
      data-state={actions.copyState()}
    >
      <Show
        when={props.source.compact}
        fallback={
          <>
            <Show when={actions.text()}>
              <MessageActionButton
                class="chat__copy"
                label={actions.copyFeedback()?.label ?? t("chat.message.copy")}
                onClick={actions.copy}
              >
                <Icon name={actions.copyFeedback()?.icon ?? "copy"} size="sm" />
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
                items={actions.groupTextItems(() => menuTrigger)}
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
      <MessageActionStatus controller={actions} thread />
    </div>
  );
}

export function MessageActions(props: MessageActionsProps) {
  const actions =
    props.controller ??
    createMessageActionsController(props, {
      surface: props.variant === "group" ? "thread" : "dm",
    });
  return (
    <Show
      when={props.variant === "group"}
      fallback={<DmMessageActions source={props} actions={actions} />}
    >
      <GroupMessageActions source={props} actions={actions} />
    </Show>
  );
}

export interface GroupActionFacts {
  author: string;
  bot: boolean;
  root: boolean;
  hasTask: boolean;
  canPost: boolean;
  hideReply: boolean;
  reply: () => void;
  promote: () => void;
}

function groupReplyItem(facts: GroupActionFacts): MessageActionItem | null {
  if (facts.hideReply) return null;
  return {
    action: "reply",
    label: t("group.reply.to", { name: facts.author }),
    icon: "message",
    onSelect: facts.reply,
  };
}

function groupPromoteItem(facts: GroupActionFacts): MessageActionItem | null {
  if (!facts.root || facts.hasTask || !facts.canPost) return null;
  return {
    action: "promote",
    label: t("task.promote"),
    icon: "kanban",
    onSelect: facts.promote,
  };
}

/**
 * The desktop Group author-line More menu. A wide column keeps only the
 * actions that are not already direct keys (Bot: track, Markdown, process;
 * a member has no More key); a column under 470 folds everything except
 * Reply into this menu.
 */
export function groupBylineMenuItems(
  facts: GroupActionFacts,
  actions: MessageActionsController,
  narrow: boolean,
  trigger: () => HTMLElement | undefined,
): MessageActionItem[] {
  if (!narrow) {
    if (!facts.bot) return [];
    return [
      groupPromoteItem(facts),
      actions.markdownItem("menu"),
      actions.processItem(trigger),
    ].filter((item): item is MessageActionItem => item !== null);
  }
  const items: (MessageActionItem | null)[] = [groupPromoteItem(facts), actions.copyItem("menu")];
  if (facts.bot) {
    items.push(actions.markdownItem("menu"), actions.speechItem(), actions.processItem(trigger));
  }
  return items.filter((item): item is MessageActionItem => item !== null);
}

/** The Group touch Sheet's quick row: Reply, Copy, and a Bot's read-aloud. */
export function groupSheetQuickItems(
  facts: GroupActionFacts,
  actions: MessageActionsController,
): MessageActionItem[] {
  const items: MessageActionItem[] = [];
  const reply = groupReplyItem(facts);
  if (reply) items.push({ ...reply, label: t("group.reply.short") });
  const copy = actions.copyItem("sheet");
  if (copy) items.push({ ...copy, label: t("chat.message.copyShort") });
  if (facts.bot) {
    const speech = actions.speechItem();
    if (speech) {
      items.push({
        ...speech,
        label:
          actions.speechStatus() === "playing" ? t("chatActions.speech.stopShort") : speech.label,
      });
    }
  }
  return items;
}

/** The Group touch Sheet's secondary page, including each ordinary code block. */
export function groupSheetMoreItems(
  facts: GroupActionFacts,
  actions: MessageActionsController,
  trigger: () => HTMLElement | undefined,
  blocks: readonly MessageCodeBlock[] = [],
): MessageActionItem[] {
  const items: (MessageActionItem | null)[] = [groupPromoteItem(facts)];
  if (facts.bot) {
    for (const block of blocks) items.push(actions.codeItem("sheet", block));
    items.push(actions.markdownItem("sheet"), actions.processItem(trigger));
  }
  return items.filter((item): item is MessageActionItem => item !== null);
}

export interface GroupBylineFacts extends GroupActionFacts {
  narrow: boolean;
  hasText: boolean;
  menuOpen: boolean;
  onOpenMenu: (trigger: HTMLButtonElement) => void;
  onTrigger?: (trigger: HTMLButtonElement | undefined) => void;
}

// Folded tools have no separate speech key. Indicate loading or playback on
// More without turning it into a Stop button: the menu still owns that action.
function groupMenuFeedback(actions: MessageActionsController, folded: boolean) {
  const copy = actions.menuCopyFeedback();
  if (copy) return { icon: copy.icon, state: actions.copyState() };
  const speech = actions.speechStatus();
  if (!folded || (speech !== "loading" && speech !== "playing")) return null;
  return {
    icon: speech === "loading" ? ("clock" as const) : ("volume" as const),
    state: speech,
    speechLabel: actions.speechLabel(),
  };
}

/** The desktop Group author-line tools; the row owns their open menu. */
export function GroupBylineActions(props: {
  controller: MessageActionsController;
  facts: GroupBylineFacts;
  items: MessageActionItem[];
}) {
  const actions = () => props.controller;
  const facts = () => props.facts;
  // Only a structural change may remount the keys; copy and speech updates
  // refresh the items array without changing its shape.
  const hasMore = createMemo(() => props.items.length > 0);
  const singleAction = createMemo(() => {
    const items = props.items;
    return items.length === 1 ? (items[0]?.action ?? null) : null;
  });
  const moreFeedback = createMemo(() => groupMenuFeedback(actions(), facts().narrow));

  const copyButton = () => (
    <MessageActionButton
      class={facts().bot ? "chat__copy" : "chat__turn-copy"}
      preferAbove
      icon={actions().copyIcon()}
      label={actions().copyLabel()}
      data-state={actions().buttonCopyFeedback() ? actions().copyState() : undefined}
      onClick={actions().copy}
    />
  );
  const replyButton = () => {
    if (facts().hideReply) return null;
    return (
      <MessageActionButton
        class="chat__reply"
        preferAbove
        icon="message"
        label={t("group.reply.to", { name: facts().author })}
        onClick={() => facts().reply()}
      />
    );
  };
  const promoteButton = () =>
    facts().root && !facts().hasTask && facts().canPost ? (
      <MessageActionButton
        class="chat__turn-promote"
        preferAbove
        icon="kanban"
        label={t("task.promote")}
        onClick={() => facts().promote()}
      />
    ) : null;
  const speechButton = () =>
    actions().speechVisible() ? (
      <MessageActionButton
        class="chat__speak"
        preferAbove
        icon={actions().speechIcon()}
        label={actions().speechLabel()}
        data-state={actions().speechStatus()}
        ariaBusy={actions().speechStatus() === "loading"}
        disabled={actions().speechStatus() === "loading"}
        onClick={actions().toggleSpeech}
      />
    ) : null;
  const moreButton = () => {
    if (!hasMore()) return null;
    const label = () => t("chat.message.actions");
    return (
      <MessageActionButton
        class="chat__message-menu"
        preferAbove
        icon={moreFeedback()?.icon ?? "more"}
        label={
          moreFeedback()?.speechLabel ? `${label()} · ${moreFeedback()?.speechLabel}` : label()
        }
        ariaBusy={moreFeedback()?.state === "loading"}
        ariaHasPopup="menu"
        ariaExpanded={facts().menuOpen}
        data-state={moreFeedback()?.state}
        triggerRef={(element) => facts().onTrigger?.(element)}
        onClick={(event) => facts().onOpenMenu(event.currentTarget)}
      />
    );
  };
  const renderSingle = (action: MessageActionKey) => {
    if (action === "copy") return copyButton();
    if (action === "speech") return speechButton();
    if (action === "promote") return promoteButton();
    // Even alone, View process belongs in More. Its registered button stays
    // mounted as the return target after the Run dialog closes.
    return moreButton();
  };
  const canPromote = () => facts().root && !facts().hasTask && facts().canPost;

  return (
    <>
      {(() => {
        const single = singleAction();
        if (facts().narrow) {
          if (!facts().hideReply) {
            return (
              <>
                {replyButton()}
                {moreButton()}
              </>
            );
          }
          if (single !== null) return renderSingle(single);
          return moreButton();
        }
        if (facts().bot) {
          const hasDirect = !facts().hideReply || facts().hasText || actions().speechVisible();
          if (!hasDirect && single !== null) return renderSingle(single);
          return (
            <>
              {hasDirect ? (
                <>
                  {replyButton()}
                  {facts().hasText ? copyButton() : null}
                  {speechButton()}
                </>
              ) : null}
              {moreButton()}
            </>
          );
        }
        const hasDirect = !facts().hideReply || canPromote() || facts().hasText;
        if (!hasDirect && single !== null) return renderSingle(single);
        return (
          <>
            {hasDirect ? (
              <>
                {replyButton()}
                {promoteButton()}
                {facts().hasText ? copyButton() : null}
              </>
            ) : null}
            {moreButton()}
          </>
        );
      })()}
    </>
  );
}

/** The continuation row's one ⋯ key in the empty avatar track. */
export function GroupContinuedActions(props: {
  controller: MessageActionsController;
  label: string;
  open: boolean;
  onOpen: (trigger: HTMLButtonElement) => void;
  onTrigger?: (trigger: HTMLButtonElement | undefined) => void;
}) {
  const feedback = createMemo(() => groupMenuFeedback(props.controller, true));
  return (
    <MessageActionButton
      class="chat__continued-menu"
      icon={feedback()?.icon ?? "more"}
      label={feedback()?.speechLabel ? `${props.label} · ${feedback()?.speechLabel}` : props.label}
      ariaBusy={feedback()?.state === "loading"}
      ariaHasPopup="menu"
      ariaExpanded={props.open}
      data-state={feedback()?.state}
      triggerRef={(element) => {
        props.controller.setRoot(element);
        props.onTrigger?.(element);
      }}
      onClick={(event) => props.onOpen(event.currentTarget)}
    />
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
  origin: CopyActionOrigin = "context",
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
  pushItem(items, actions.copyItem(origin));
  if (facts.bot) {
    pushItem(items, actions.markdownItem(origin));
    if (!facts.grouped) pushItem(items, actions.quoteItem());
    pushItem(items, actions.speechItem());
    pushItem(items, actions.processItem(facts.runTrigger));
  }
  return items;
}

function pushItem(items: MessageActionItem[], item: MessageActionItem | null): void {
  if (item !== null) items.push(item);
}
