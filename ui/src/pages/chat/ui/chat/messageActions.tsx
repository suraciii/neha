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
  codeItem: (origin?: CopyActionOrigin) => MessageActionItem | null;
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
  // Group/Thread menus keep their pre-PR2 collections until PR 2.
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
  // A one-to-one Chat keeps a failed copy until Retry or the next action; the
  // Group keeps its previous transient feedback until PR 2.
  persistentCopyFailure?: boolean;
  // The one-to-one Chat maps a context-menu copy onto a readable key or one
  // quiet receipt; Group/Thread keep their pre-PR2 key feedback mapping.
  readableContextFallback?: boolean;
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
    resetOnFail: !(options.persistentCopyFailure ?? true),
  });
  const [copyKind, setCopyKind] = createSignal<CopyActionKind>("copy");
  const [copyOrigin, setCopyOrigin] = createSignal<CopyActionOrigin>("button");
  // A context-menu copy normally shows its result on the key that owns the
  // same action. Only a key the reader can actually see in the reading
  // viewport carries that in-place check; otherwise one quiet receipt carries
  // the visible result while the existing status stays the single live line.
  const [contextFeedbackTarget, setContextFeedbackTarget] = createSignal<
    "button" | "menu" | "receipt"
  >("receipt");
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
  // A context-menu copy maps to the key that owns the same action: Copy shows
  // on the Copy key (or the narrow column's menu key, decided by the layout),
  // while Copy Markdown shows on the menu key.
  const contextButtonTarget = () =>
    copyOrigin() === "context" && contextFeedbackTarget() === "button";
  const contextMenuTarget = () => copyOrigin() === "context" && contextFeedbackTarget() === "menu";
  const buttonCopyFeedback = () =>
    copyOrigin() === "button" || contextButtonTarget() ? feedback() : null;
  const menuCopyFeedback = () =>
    copyOrigin() === "menu" || contextMenuTarget() ? feedback() : null;
  const copyLabel = () => buttonCopyFeedback()?.label ?? t("chat.message.copy");
  const copyIcon = (): IconName => buttonCopyFeedback()?.icon ?? "copy";

  let lastCopy: {
    origin: CopyActionOrigin;
    kind: CopyActionKind;
    run: () => Promise<"copied" | "failed" | "cancelled">;
  } | null = null;

  function contextTarget(kind: CopyActionKind): HTMLElement | null {
    const host = root();
    if (!host) return null;
    const find = (selector: string) =>
      host.matches(selector) ? host : host.querySelector<HTMLElement>(selector);
    if (kind === "copy") {
      return find(".chat__copy, .chat__message-menu, .chat__turn-copy");
    }
    if (kind === "copyMarkdown") {
      return find(".chat__message-menu");
    }
    return null;
  }

  function resolveContextFeedback(kind: CopyActionKind): "button" | "menu" | "receipt" {
    const key = contextTarget(kind);
    if ((options.readableContextFallback ?? true) && !isInReadableViewport(key)) return "receipt";
    if (kind === "copyMarkdown") return "menu";
    return key?.classList.contains("chat__copy") || key?.classList.contains("chat__turn-copy")
      ? "button"
      : "menu";
  }

  function report(origin: CopyActionOrigin, kind: CopyActionKind, outcome: string): void {
    if (origin === "sheet") {
      if (outcome === "copied") props.onCopyReceipt?.(kind);
      return;
    }
    if (origin === "context") {
      const target = resolveContextFeedback(kind);
      setContextFeedbackTarget(target);
      if (outcome === "copied" && target === "receipt") props.onCopyReceipt?.(kind);
    }
  }

  function invokeCopy(
    origin: CopyActionOrigin,
    kind: CopyActionKind,
    run: () => Promise<"copied" | "failed" | "cancelled">,
  ): void {
    setCopyOrigin(origin);
    setCopyKind(kind);
    lastCopy = { origin, kind, run };
    void run().then((outcome) => report(origin, kind, outcome));
  }

  function retryCopy(): void {
    const action = lastCopy;
    if (!action) return;
    void action.run().then((outcome) => report(action.origin, action.kind, outcome));
  }

  function copyWithOrigin(origin: CopyActionOrigin): void {
    const kind: CopyActionKind = "copy";
    const text = props.text;
    if (!text) return;
    setCopyOrigin(origin);
    setCopyKind(kind);
    if (props.plainCopy === true) {
      const write = () => copyFeedback.copy(text);
      lastCopy = { origin, kind, run: write };
      void write().then((outcome) => report(origin, kind, outcome));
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
    const write = () => copyFeedback.copyRich(markdown.html, markdown.plain);
    lastCopy = { origin, kind, run: write };
    void write().then((outcome) => report(origin, kind, outcome));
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
  const copyCodeWithOrigin = (origin: CopyActionOrigin) => {
    const code = codeText();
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
  const codeItem = (origin: CopyActionOrigin = "menu"): MessageActionItem | null => {
    const code = codeText();
    return code !== null
      ? {
          action: "copyCode",
          label: t("chat.markdown.copyCode"),
          icon: "copy",
          onSelect: () => copyCodeWithOrigin(origin),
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
  // Group/Thread surfaces keep their pre-PR2 controls; one-to-one Chats use
  // the quiet末块 anchor. Defaults to the one-to-one surface.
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

export function MessageActionStatus(props: {
  controller: MessageActionsController;
  class?: string;
  announce?: boolean;
  messageId?: string;
  // The Group keeps its pre-PR2 toolbar: speech failure and a polite status,
  // never the one-to-one persistent copy failure row.
  variant?: "dm" | "group";
}) {
  const actions = () => props.controller;
  const speechFailure = () => actions().speechFailure();
  const group = () => props.variant === "group";
  return (
    <div class={["chat__action-status", props.class ?? ""].filter(Boolean).join(" ")}>
      <Show when={!group() && actions().copyState() === "failed"}>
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
          {group()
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
      <MessageActionStatus controller={actions} variant="group" />
    </div>
  );
}

export function MessageActions(props: MessageActionsProps) {
  const actions =
    props.controller ??
    createMessageActionsController(props, {
      persistentCopyFailure: props.variant !== "group",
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
  pushItem(items, actions.copyItem("context"));
  if (facts.bot) {
    pushItem(items, actions.markdownItem("context"));
    if (!facts.grouped) pushItem(items, actions.quoteItem());
    pushItem(items, actions.speechItem());
    pushItem(items, actions.processItem(facts.runTrigger));
  }
  return items;
}

function pushItem(items: MessageActionItem[], item: MessageActionItem | null): void {
  if (item !== null) items.push(item);
}
