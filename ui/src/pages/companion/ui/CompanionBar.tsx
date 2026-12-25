import { createEffect, createMemo, createSignal, For, onCleanup, onSettled, Show } from "solid-js";

import { BotAvatar } from "@/entities/bot";
import type { BotPicture } from "@/shared/api";
import {
  type CompanionAttachment,
  type CompanionPendingKind,
  type CompanionState,
  companionBridge,
} from "@/shared/desktop";
import { type MessageKey, t } from "@/shared/i18n";
import { closeShortcutLayer, watchSystemTheme } from "@/shared/lib/interaction";
import Banner, { type BannerTone } from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import Spinner from "@/shared/ui/Spinner";
import "./CompanionBar.css";

const PENDING_LABEL_KEYS: Record<CompanionPendingKind, MessageKey> = {
  approval: "companion.bar.openNeedsApproval",
  question: "companion.bar.openNeedsQuestion",
  credential: "companion.bar.openNeedsCredential",
  control_request: "companion.bar.openNeedsControl",
};

function readFileAsBase64(file: File): Promise<CompanionAttachment | null> {
  if (!file.type.startsWith("image/")) return Promise.resolve(null);
  return new Promise((resolve) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = typeof reader.result === "string" ? reader.result : "";
      const comma = result.indexOf(",");
      if (comma < 0) {
        resolve(null);
        return;
      }
      resolve({
        name: file.name || "pasted-image.png",
        mediaType: file.type,
        base64: result.slice(comma + 1),
      });
    };
    reader.onerror = () => resolve(null);
    reader.readAsDataURL(file);
  });
}

const FALLBACK_BRAND_PICTURE: BotPicture = { engine: "vermilion" };

export default function CompanionBar() {
  const bridge = companionBridge();
  const [state, setState] = createSignal<CompanionState | null>(null);
  const [draft, setDraft] = createSignal("");
  const [composing, setComposing] = createSignal(false);
  const [draftingLatched, setDraftingLatched] = createSignal(false);
  const [attachment, setAttachment] = createSignal<CompanionAttachment | null>(null);
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [spaceMenuOpen, setSpaceMenuOpen] = createSignal(false);
  const [sending, setSending] = createSignal(false);
  const [dismissedRequestId, setDismissedRequestId] = createSignal<string | null>(null);
  let lastReportedDrafting = false;

  createEffect(
    () => ({ text: draft().trim(), isComposing: composing() }),
    ({ text, isComposing }) => {
      if (text.length === 0) {
        setDraftingLatched(false);
      } else if (!isComposing) {
        setDraftingLatched(true);
      }
      // Subsequent IME words keep `draftingLatched` true so the orb stays
      // peacefully in pose 02 instead of snapping back mid-sentence.
    },
  );

  createEffect(
    () => draftingLatched(),
    (active) => {
      if (active === lastReportedDrafting) return;
      lastReportedDrafting = active;
      void bridge?.act({ type: "setBarDrafting", active });
    },
  );

  onCleanup(() => {
    if (lastReportedDrafting) {
      lastReportedDrafting = false;
      void bridge?.act({ type: "setBarDrafting", active: false });
    }
  });

  let shellRef: HTMLDivElement | undefined;
  let inputRef: HTMLTextAreaElement | undefined;
  let botBtnRef: HTMLButtonElement | undefined;
  let spaceBtnRef: HTMLButtonElement | undefined;
  let botMenuPanelRef: HTMLDivElement | undefined;
  let spaceMenuPanelRef: HTMLDivElement | undefined;

  function syncWindowHeight() {
    if (!bridge || !shellRef) return;
    let measured = Math.ceil(shellRef.getBoundingClientRect().height) + 24;
    const activePanel = menuOpen()
      ? botMenuPanelRef
      : spaceMenuOpen()
        ? spaceMenuPanelRef
        : undefined;
    const activeAnchor = menuOpen() ? botBtnRef : spaceMenuOpen() ? spaceBtnRef : undefined;
    if (activePanel?.isConnected) {
      const anchorBottom = activeAnchor
        ? activeAnchor.getBoundingClientRect().bottom
        : shellRef.getBoundingClientRect().bottom;
      const menuHeight = Math.min(
        240,
        Math.max(activePanel.scrollHeight, activePanel.offsetHeight),
      );
      measured = Math.max(measured, Math.ceil(anchorBottom + 6 + menuHeight + 16));
    }
    void bridge.act({ type: "resizeBar", height: measured });
  }

  createEffect(
    () => bridge,
    (activeBridge) => {
      if (!activeBridge) return;
      let active = true;
      let receivedPush = false;
      void activeBridge.getState().then((initial) => {
        if (active && !receivedPush && initial) setState(initial);
      });
      const stop = activeBridge.onState((next) => {
        if (!active) return;
        receivedPush = true;
        const prev = state();
        setState(next);
        if (
          !next.reply ||
          next.reply.status !== "sending" ||
          prev?.activeSpaceKey !== next.activeSpaceKey
        ) {
          setSending(false);
        }
      });
      return () => {
        active = false;
        stop();
      };
    },
  );

  onSettled(() => {
    const stopTheme = watchSystemTheme();
    inputRef?.focus();
    const onFocus = () => {
      inputRef?.focus();
      if (draftingLatched()) {
        lastReportedDrafting = true;
        void bridge?.act({ type: "setBarDrafting", active: true });
      }
    };
    const onGlobalKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape") return;
      event.preventDefault();
      if (closeShortcutLayer()) return;
      if (menuOpen()) {
        setMenuOpen(false);
        return;
      }
      if (spaceMenuOpen()) {
        setSpaceMenuOpen(false);
        return;
      }
      void bridge?.act({ type: "closeBar" });
    };
    window.addEventListener("focus", onFocus);
    window.addEventListener("keydown", onGlobalKeyDown);
    let observer: ResizeObserver | null = null;
    if (typeof ResizeObserver === "function" && shellRef) {
      observer = new ResizeObserver(() => syncWindowHeight());
      observer.observe(shellRef);
    }
    syncWindowHeight();
    return () => {
      stopTheme();
      window.removeEventListener("focus", onFocus);
      window.removeEventListener("keydown", onGlobalKeyDown);
      observer?.disconnect();
    };
  });

  const bots = createMemo(() => state()?.bots ?? []);
  const contexts = createMemo(() => state()?.contexts ?? []);
  const pickerState = createMemo(() => state()?.picker ?? null);
  const activeBot = createMemo(() => {
    const list = bots();
    if (list.length === 0) return null;
    const id = state()?.activeBotId;
    return list.find((bot) => bot.id === id) ?? list[0] ?? null;
  });

  const visibleReply = createMemo(() => {
    const reply = state()?.reply ?? null;
    if (!reply || reply.status === "idle") return null;
    if (reply.requestId && reply.requestId === dismissedRequestId()) return null;
    return reply;
  });

  const pickerNotice = createMemo(
    (): {
      text: string;
      tone: BannerTone;
      settingsKind?: "accessibility" | "screenRecording";
    } | null => {
      const picker = pickerState();
      if (!picker) return null;
      if (picker.error === "password_protected") {
        return { text: t("companion.bar.pickerPassword"), tone: "warning" };
      }
      if (picker.error === "screen_recording_denied") {
        return {
          text: t("companion.bar.pickerScreenRecording"),
          tone: "error",
          settingsKind: state()?.platform === "darwin" ? "screenRecording" : undefined,
        };
      }
      if (picker.error === "capture_failed") {
        return { text: t("companion.bar.pickerCaptureFailed"), tone: "error" };
      }
      if (
        state()?.platform === "darwin" &&
        picker.active &&
        picker.permissions.supported &&
        !picker.permissions.accessibility
      ) {
        return {
          text: t("companion.bar.pickerAccessibility"),
          tone: "warning",
          settingsKind: "accessibility",
        };
      }
      return null;
    },
  );

  createEffect(
    () =>
      [
        attachment(),
        contexts().length,
        pickerNotice(),
        menuOpen(),
        spaceMenuOpen(),
        visibleReply(),
      ] as const,
    () => {
      // Re-measure when chips, notices, menus, or the reply card expand/collapse.
      queueMicrotask(() => syncWindowHeight());
    },
  );

  function selectBot(botId: string) {
    setMenuOpen(false);
    setState((prev) => (prev ? { ...prev, activeBotId: botId } : prev));
    void bridge?.act({ type: "selectBot", botId });
    inputRef?.focus();
  }

  function cycleBot(direction: 1 | -1) {
    const list = bots();
    if (list.length < 2) return;
    const currentId = activeBot()?.id;
    const index = Math.max(
      0,
      list.findIndex((bot) => bot.id === currentId),
    );
    const next = list[(index + direction + list.length) % list.length];
    if (next) selectBot(next.id);
  }

  async function submit() {
    const bot = activeBot();
    const text = (inputRef?.value ?? draft()).trim();
    const file = attachment();
    const selectedContexts = contexts();
    if (!bridge || !bot || (text === "" && !file && selectedContexts.length === 0) || sending()) {
      return;
    }
    const requestId = `cmp-${Date.now()}`;
    setSending(true);
    setDismissedRequestId(null);
    // Dispatch `sendMessage` before clearing the local draft so the desktop
    // shell atomically transitions `barDrafting` -> `barSubmitting` without
    // broadcasting an empty gap frame to the companion orb.
    const sendPromise = bridge.act({
      type: "sendMessage",
      botId: bot.id,
      text,
      attachment: file,
      contexts: selectedContexts,
      requestId,
    });
    setDraft("");
    setDraftingLatched(false);
    if (inputRef) inputRef.value = "";
    setAttachment(null);
    try {
      const res = await sendPromise;
      if (!res?.ok) {
        setSending(false);
        setDraft(text);
        if (inputRef) inputRef.value = text;
        if (file) setAttachment(file);
      }
    } catch {
      setSending(false);
      setDraft(text);
      if (inputRef) inputRef.value = text;
      if (file) setAttachment(file);
    }
  }

  function handleKeyDown(event: KeyboardEvent) {
    if (event.key === "Tab") {
      event.preventDefault();
      cycleBot(event.shiftKey ? -1 : 1);
      return;
    }
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      void submit();
    }
  }

  async function handlePaste(event: ClipboardEvent) {
    const items = event.clipboardData?.items;
    if (!items) return;
    for (const item of Array.from(items)) {
      if (item.type.startsWith("image/")) {
        const file = item.getAsFile();
        if (!file) continue;
        event.preventDefault();
        const encoded = await readFileAsBase64(file);
        if (encoded) setAttachment(encoded);
        return;
      }
    }
  }

  const placeholder = createMemo(() => {
    const bot = activeBot();
    return bot
      ? t("companion.bar.placeholder", { bot: bot.name })
      : t("companion.bar.placeholderEmpty");
  });

  const canSend = createMemo(
    () =>
      Boolean(activeBot()) &&
      (draft().trim() !== "" || attachment() !== null || contexts().length > 0) &&
      !sending(),
  );

  return (
    <main class="companion-bar">
      <div class="companion-bar__shell" ref={shellRef}>
        <Show when={contexts().length > 0 || attachment() !== null}>
          <div class="companion-bar__chips">
            <For each={contexts()}>
              {(chip) => (
                <span class="companion-bar__chip">
                  <Show
                    when={
                      chip.image &&
                      (chip.image.mediaType === "image/png" ||
                        chip.image.mediaType === "image/jpeg" ||
                        chip.image.mediaType === "image/webp")
                        ? chip.image
                        : null
                    }
                    fallback={<Icon name="pointer" size="sm" />}
                  >
                    {(img) => (
                      <img
                        class="companion-bar__thumb"
                        src={`data:${img().mediaType};base64,${img().base64}`}
                        alt=""
                      />
                    )}
                  </Show>
                  <span class="companion-bar__chip-name">
                    {chip.appName && chip.label && chip.label !== chip.appName
                      ? `${chip.appName} · ${chip.label}`
                      : chip.label || chip.windowTitle || chip.appName}
                  </span>
                  <IconButton
                    icon="x"
                    label={t("companion.bar.contextRemove")}
                    onClick={() => void bridge?.act({ type: "pickerRemoveContext", id: chip.id })}
                  />
                </span>
              )}
            </For>
            <Show when={attachment()}>
              {(att) => (
                <span class="companion-bar__chip">
                  <Icon name="image" size="sm" />
                  <span class="companion-bar__chip-name">{att().name}</span>
                  <IconButton
                    icon="x"
                    label={t("companion.bar.attachRemove")}
                    onClick={() => setAttachment(null)}
                  />
                </span>
              )}
            </Show>
          </div>
        </Show>

        <div class="companion-bar__pill">
          <button
            ref={botBtnRef}
            type="button"
            class="companion-bar__bot-btn"
            aria-label={t("companion.bar.switchBot", { bot: activeBot()?.name ?? "Neha" })}
            aria-haspopup="menu"
            aria-expanded={menuOpen() ? "true" : "false"}
            disabled={bots().length === 0}
            onClick={() => {
              setSpaceMenuOpen(false);
              setMenuOpen((open) => !open);
            }}
          >
            <BotAvatar
              name={activeBot()?.name ?? "Neha"}
              picture={activeBot() ? (activeBot()?.picture ?? null) : FALLBACK_BRAND_PICTURE}
              state={activeBot()?.state ?? "idle"}
              size="md"
              showDot={false}
            />
          </button>

          <textarea
            ref={inputRef}
            class="companion-bar__input"
            rows={1}
            value={draft()}
            placeholder={placeholder()}
            disabled={bots().length === 0}
            onCompositionStart={() => setComposing(true)}
            onCompositionEnd={(event) => {
              setComposing(false);
              setDraft(event.currentTarget.value);
            }}
            onInput={(event) => setDraft(event.currentTarget.value)}
            onKeyDown={handleKeyDown}
            onPaste={(event) => void handlePaste(event)}
          />

          <div class="companion-bar__actions">
            <Show when={pickerState()?.permissions.supported !== false}>
              <IconButton
                icon="pointer"
                label={t("companion.bar.pickerToggle")}
                variant={pickerState()?.active ? "soft" : "ghost"}
                ariaPressed={pickerState()?.active === true}
                onClick={() => void bridge?.act({ type: "pickerToggle" })}
              />
            </Show>
            <Show when={canSend()}>
              <IconButton
                icon="send"
                label={t("companion.bar.send")}
                shape="circle"
                variant="primary"
                class="companion-bar__send"
                onClick={() => void submit()}
              />
            </Show>
            <Show when={!canSend()}>
              <IconButton
                icon="mic"
                label={t("companion.bar.dictate")}
                disabled={!activeBot() || state()?.voice?.canDictate === false}
                onClick={() => {
                  const bot = activeBot();
                  if (bot) void bridge?.act({ type: "startDictation", botId: bot.id });
                }}
              />
              <IconButton
                icon="voice"
                label={t("companion.bar.voice")}
                shape="circle"
                variant="primary"
                class="companion-bar__voice"
                disabled={!activeBot() || state()?.voice?.canVoice === false}
                onClick={() => {
                  const bot = activeBot();
                  if (bot) void bridge?.act({ type: "startVoice", botId: bot.id });
                }}
              />
            </Show>
          </div>
        </div>

        <Show when={pickerNotice()}>
          {(notice) => (
            <Banner
              tone={notice().tone}
              class="companion-bar__notice"
              action={
                <Show when={notice().settingsKind}>
                  {(kind) => (
                    <Button
                      size="sm"
                      onClick={() => void bridge?.act({ type: "pickerOpenSettings", kind: kind() })}
                    >
                      {t("companion.bar.pickerOpenSettings")}
                    </Button>
                  )}
                </Show>
              }
            >
              {notice().text}
            </Banner>
          )}
        </Show>

        <Show when={state()?.multiSpace && state()?.spaceLabel}>
          <div class="companion-bar__meta">
            <button
              ref={spaceBtnRef}
              type="button"
              class="companion-bar__space-btn"
              aria-label={t("companion.bar.spaceSwitch")}
              aria-haspopup="menu"
              aria-expanded={spaceMenuOpen() ? "true" : "false"}
              onClick={() => {
                setMenuOpen(false);
                setSpaceMenuOpen((open) => !open);
              }}
            >
              <span>{state()?.spaceLabel}</span>
              <Icon name="chevron-down" size="sm" />
            </button>
          </div>
        </Show>

        <MenuPanel
          anchor={botBtnRef}
          open={menuOpen() && bots().length > 0}
          label={t("companion.bar.switchBot", { bot: activeBot()?.name ?? "Neha" })}
          onClose={() => setMenuOpen(false)}
          align="start"
          minWidth={220}
          maxWidth={320}
          panelRef={(element) => {
            botMenuPanelRef = element;
            queueMicrotask(() => syncWindowHeight());
          }}
        >
          <For each={bots()}>
            {(bot) => (
              <MenuItem
                start={
                  <BotAvatar
                    name={bot.name}
                    picture={bot.picture ?? null}
                    state={bot.state}
                    size="sm"
                    showDot={false}
                  />
                }
                label={bot.name}
                checked={bot.id === activeBot()?.id}
                iconEnd={bot.id === activeBot()?.id ? "check" : undefined}
                onSelect={() => selectBot(bot.id)}
              />
            )}
          </For>
        </MenuPanel>

        <MenuPanel
          anchor={spaceBtnRef}
          open={spaceMenuOpen() && (state()?.spaces.length ?? 0) > 1}
          label={t("companion.bar.spaceSwitch")}
          onClose={() => setSpaceMenuOpen(false)}
          align="end"
          minWidth={200}
          maxWidth={320}
          panelRef={(element) => {
            spaceMenuPanelRef = element;
            queueMicrotask(() => syncWindowHeight());
          }}
        >
          <For each={state()?.spaces ?? []}>
            {(space) => (
              <MenuItem
                label={space.label}
                checked={space.active}
                iconEnd={space.active ? "check" : undefined}
                onSelect={() => {
                  setSpaceMenuOpen(false);
                  void bridge?.act({ type: "switchSpace", key: space.key });
                }}
              />
            )}
          </For>
        </MenuPanel>

        <Show when={state() !== null && bots().length === 0}>
          <div class="companion-bar__reply">
            <p class="companion-bar__reply-text">{t("companion.bar.noBots")}</p>
            <div class="companion-bar__reply-foot">
              <Button size="sm" onClick={() => void bridge?.act({ type: "openMain" })}>
                {t("companion.bar.openInNeha")}
              </Button>
            </div>
          </div>
        </Show>

        <Show when={visibleReply()}>
          {(reply) => (
            <section class="companion-bar__reply" aria-live="polite">
              <div class="companion-bar__reply-head">
                <span class="companion-bar__reply-status">
                  <Show
                    when={
                      reply().status === "sending" ||
                      reply().status === "working" ||
                      reply().status === "streaming"
                    }
                  >
                    <Spinner size="sm" />
                  </Show>
                  <span>
                    {reply().activity ||
                      (reply().status === "sending"
                        ? t("companion.bar.sending")
                        : reply().status === "working"
                          ? t("companion.bar.working")
                          : (activeBot()?.name ?? "Neha"))}
                  </span>
                </span>
                <div class="companion-bar__reply-tools">
                  <IconButton
                    icon="arrow-up-right"
                    label={t("companion.bar.openInNeha")}
                    onClick={() =>
                      void bridge?.act({
                        type: "openChat",
                        botId: reply().botId ?? activeBot()?.id ?? "",
                        chatId: reply().chatId,
                        messageId: reply().messageId,
                      })
                    }
                  />
                  <IconButton
                    icon="x"
                    label={t("companion.bar.close")}
                    onClick={() => setDismissedRequestId(reply().requestId ?? "__dismissed__")}
                  />
                </div>
              </div>

              <Show when={reply().text}>
                <p class="companion-bar__reply-text">{reply().text}</p>
              </Show>

              <Show when={reply().error}>
                {(message) => <Banner tone="error">{message()}</Banner>}
              </Show>

              <Show when={reply().pendingKind}>
                {(kind) => (
                  <div class="companion-bar__reply-foot">
                    <Button
                      size="sm"
                      onClick={() =>
                        void bridge?.act({
                          type: "openChat",
                          botId: reply().botId ?? activeBot()?.id ?? "",
                          chatId: reply().chatId,
                          messageId: reply().messageId,
                        })
                      }
                    >
                      {t(PENDING_LABEL_KEYS[kind()])}
                    </Button>
                  </div>
                )}
              </Show>
            </section>
          )}
        </Show>
      </div>
    </main>
  );
}
