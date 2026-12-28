import {
  createEffect,
  createMemo,
  createSignal,
  For,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";

import { BotAvatar } from "@/entities/bot";
import type { BotPicture } from "@/shared/api";
import {
  type CompanionAttachment,
  type CompanionContextChip,
  type CompanionHistoryTurn,
  type CompanionPendingKind,
  type CompanionState,
  companionBridge,
} from "@/shared/desktop";
import { type MessageKey, t } from "@/shared/i18n";
import { escapeControls } from "@/shared/lib/format";
import { closeShortcutLayer, createCopyFeedback, watchSystemTheme } from "@/shared/lib/interaction";
import Banner, { type BannerTone } from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Markdown from "@/shared/ui/Markdown";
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

function sameContextChip(a: CompanionContextChip, b: CompanionContextChip): boolean {
  if (a === b) return true;
  if (
    a.id !== b.id ||
    a.appName !== b.appName ||
    a.windowTitle !== b.windowTitle ||
    a.role !== b.role ||
    a.label !== b.label ||
    a.url !== b.url ||
    a.textPreview !== b.textPreview ||
    a.bounds.x !== b.bounds.x ||
    a.bounds.y !== b.bounds.y ||
    a.bounds.width !== b.bounds.width ||
    a.bounds.height !== b.bounds.height
  ) {
    return false;
  }
  if (a.image === b.image) return true;
  if (!a.image || !b.image) return false;
  return (
    a.image.name === b.image.name &&
    a.image.mediaType === b.image.mediaType &&
    a.image.width === b.image.width &&
    a.image.height === b.image.height &&
    a.image.base64 === b.image.base64
  );
}

function sameHistoryTurn(a: CompanionHistoryTurn, b: CompanionHistoryTurn): boolean {
  return (
    a === b ||
    (a.requestId === b.requestId &&
      a.botId === b.botId &&
      a.prompt === b.prompt &&
      a.replyText === b.replyText)
  );
}

function formatChipLabel(chip: CompanionContextChip): string {
  const raw =
    chip.appName && chip.label && chip.label !== chip.appName
      ? `${chip.appName} · ${chip.label}`
      : chip.label || chip.windowTitle || chip.appName;
  return escapeControls(raw);
}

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
  const [previewChipId, setPreviewChipId] = createSignal<string | null>(null);
  const [historyOpen, setHistoryOpen] = createSignal(false);
  const [pendingAutoSubmitIds, setPendingAutoSubmitIds] = createSignal<ReadonlySet<string> | null>(
    null,
  );
  let lastReportedDrafting = false;
  let cleanupBarDrag: (() => void) | null = null;
  let replyBodyRef: HTMLDivElement | undefined;
  const replyCopy = createCopyFeedback({
    fallbackElement: () => replyBodyRef,
  });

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
    cleanupBarDrag?.();
    cleanupBarDrag = null;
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
        const spaceChanged = prev?.activeSpaceKey !== next.activeSpaceKey;
        if (spaceChanged || !next.signedIn) {
          setPendingAutoSubmitIds(null);
          setPreviewChipId(null);
          setHistoryOpen(false);
        }
        if (spaceChanged || (!next.barSubmitting && next.reply?.status !== "sending")) {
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
      if (previewChip()) {
        setPreviewChipId(null);
        return;
      }
      if (historyOpen()) {
        setHistoryOpen(false);
        return;
      }
      if (pickerState()?.active) {
        setPendingAutoSubmitIds(null);
        void bridge?.act({ type: "pickerCancel", closeIfEmpty: false });
        return;
      }
      if (isPinned()) {
        setPendingAutoSubmitIds(null);
        inputRef?.blur();
        return;
      }
      setPendingAutoSubmitIds(null);
      void bridge?.act({ type: "closeBar" });
    };
    const onLinkClick = (event: MouseEvent) => {
      const target = event.target as Element | null;
      if (!target?.closest(".companion-bar__reply-body")) return;
      const anchor = target.closest<HTMLAnchorElement>("a[href]");
      if (!anchor) return;
      const href = anchor.getAttribute("href") ?? "";
      if (!/^https?:\/\//i.test(href)) return;
      event.preventDefault();
      void bridge?.act({ type: "openExternal", url: anchor.href });
    };
    window.addEventListener("focus", onFocus);
    window.addEventListener("keydown", onGlobalKeyDown);
    window.addEventListener("click", onLinkClick);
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
      window.removeEventListener("click", onLinkClick);
      observer?.disconnect();
    };
  });

  const bots = createMemo(() => state()?.bots ?? []);
  const contexts = createMemo((prev?: CompanionContextChip[]) => {
    const next = state()?.contexts ?? [];
    if (!prev) return next;
    if (prev.length === 0) return next.length === 0 ? prev : next;
    const prevById = new Map(prev.map((item) => [item.id, item]));
    let reusedAll = prev.length === next.length;
    const stabilized = next.map((item, idx) => {
      const prior = prevById.get(item.id);
      if (prior && sameContextChip(prior, item)) {
        if (prev[idx] !== prior) reusedAll = false;
        return prior;
      }
      reusedAll = false;
      return item;
    });
    return reusedAll ? prev : stabilized;
  });
  const history = createMemo((prev?: CompanionHistoryTurn[]) => {
    const next = state()?.history ?? [];
    if (!prev) return next;
    if (prev.length === 0) return next.length === 0 ? prev : next;
    const prevById = new Map(prev.map((item) => [item.requestId, item]));
    let reusedAll = prev.length === next.length;
    const stabilized = next.map((item, idx) => {
      const prior = prevById.get(item.requestId);
      if (prior && sameHistoryTurn(prior, item)) {
        if (prev[idx] !== prior) reusedAll = false;
        return prior;
      }
      reusedAll = false;
      return item;
    });
    return reusedAll ? prev : stabilized;
  });
  const pickerState = createMemo(() => state()?.picker ?? null);
  const isPinned = createMemo(() => state()?.barPinned === true);
  const previewChip = createMemo(() => {
    const id = previewChipId();
    if (!id) return null;
    const match = contexts().find((chip) => chip.id === id) ?? null;
    if (!match?.image) return null;
    if (
      match.image.mediaType !== "image/png" &&
      match.image.mediaType !== "image/jpeg" &&
      match.image.mediaType !== "image/webp"
    ) {
      return null;
    }
    return match;
  });
  const activeBot = createMemo(() => {
    const list = bots();
    if (list.length === 0) return null;
    const id = state()?.activeBotId;
    return list.find((bot) => bot.id === id) ?? list[0] ?? null;
  });

  const visibleReply = createMemo(() => {
    const reply = state()?.reply ?? null;
    if (!reply || reply.status === "idle") return null;
    const bot = activeBot();
    if (reply.botId && bot && reply.botId !== bot.id) return null;
    return reply;
  });

  createEffect(
    () => visibleReply()?.requestId ?? null,
    () => {
      replyCopy.reset();
    },
  );

  createEffect(
    () => ({
      capturing: pickerState()?.capturing === true,
      armedIds: pendingAutoSubmitIds(),
      error: pickerState()?.error ?? null,
      chips: contexts(),
    }),
    ({ capturing, armedIds, error, chips }) => {
      if (capturing || armedIds === null) return;
      setPendingAutoSubmitIds(null);
      if (error) return;
      if (!chips.some((chip) => !armedIds.has(chip.id))) return;
      untrack(() => {
        void submit();
      });
    },
  );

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
    () => ({
      pinned: isPinned(),
      hasHistory: history().length > 0,
    }),
    ({ pinned, hasHistory }) => {
      if (!pinned || !hasHistory) setHistoryOpen(false);
    },
  );

  createEffect(
    () => ({
      id: previewChipId(),
      chips: contexts(),
    }),
    ({ id, chips }) => {
      if (id !== null && !chips.some((chip) => chip.id === id)) {
        setPreviewChipId(null);
      }
    },
  );

  createEffect(
    () =>
      [
        attachment(),
        contexts().length,
        previewChip()?.id ?? null,
        history().length,
        historyOpen(),
        pickerState()?.capturing === true,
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
    setPendingAutoSubmitIds(null);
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
    setPendingAutoSubmitIds(null);
    setPreviewChipId(null);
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
    if (event.key === "Tab" && event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      cycleBot(event.shiftKey ? -1 : 1);
      return;
    }
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      if (pickerState()?.capturing === true) {
        setPendingAutoSubmitIds(new Set(contexts().map((chip) => chip.id)));
        return;
      }
      void submit();
    }
  }

  function handleBarDragStart(event: PointerEvent) {
    if (event.button !== 0 || !bridge) return;
    if ((event.target as HTMLElement | null)?.closest("button")) return;
    event.preventDefault();
    cleanupBarDrag?.();
    cleanupBarDrag = null;
    let lastX = event.screenX;
    let lastY = event.screenY;
    void bridge.act({ type: "startBarDrag" });
    const handle = event.currentTarget as HTMLElement | null;
    try {
      handle?.setPointerCapture(event.pointerId);
    } catch {
      // Synthetic pointer events in tests may not have an active pointer id.
    }

    const onMove = (moveEvent: PointerEvent) => {
      const dx = moveEvent.screenX - lastX;
      const dy = moveEvent.screenY - lastY;
      lastX = moveEvent.screenX;
      lastY = moveEvent.screenY;
      if (dx !== 0 || dy !== 0) {
        void bridge.act({ type: "moveBar", dx, dy });
      }
    };

    const detach = () => {
      window.removeEventListener("pointermove", onMove);
      window.removeEventListener("pointerup", finish);
      window.removeEventListener("pointercancel", finish);
      if (cleanupBarDrag === detach) cleanupBarDrag = null;
    };

    const finish = () => {
      detach();
      void bridge.act({ type: "endBarDrag" });
    };

    cleanupBarDrag = detach;
    window.addEventListener("pointermove", onMove);
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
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
    if (!bot) return t("companion.bar.placeholderEmpty");
    if (contexts().length > 0) return t("companion.bar.placeholderWithContext");
    return t("companion.bar.placeholder", { bot: bot.name });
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
        <div
          class="companion-bar__head"
          role="toolbar"
          aria-label={t("companion.bar.dragHandle")}
          onPointerDown={handleBarDragStart}
        >
          <div class="companion-bar__head-left">
            <Show when={state()?.multiSpace && state()?.spaceLabel}>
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
            </Show>
          </div>
          <span class="companion-bar__grip" aria-hidden="true" />
          <div class="companion-bar__head-tools">
            <IconButton
              icon="pin"
              label={isPinned() ? t("companion.bar.unpin") : t("companion.bar.pin")}
              variant={isPinned() ? "soft" : "ghost"}
              ariaPressed={isPinned()}
              onClick={() => void bridge?.act({ type: "setBarPinned", pinned: !isPinned() })}
            />
            <IconButton
              icon="x"
              label={t("companion.bar.close")}
              onClick={() => {
                setPendingAutoSubmitIds(null);
                void bridge?.act({ type: "closeBar" });
              }}
            />
          </div>
        </div>

        <Show
          when={contexts().length > 0 || attachment() !== null || pickerState()?.capturing === true}
        >
          <div class="companion-bar__chips">
            <For each={contexts()}>
              {(chip) => {
                const safeImage = () =>
                  chip.image &&
                  (chip.image.mediaType === "image/png" ||
                    chip.image.mediaType === "image/jpeg" ||
                    chip.image.mediaType === "image/webp")
                    ? chip.image
                    : null;
                const chipLabel = () => formatChipLabel(chip);
                return (
                  <span class="companion-bar__chip">
                    <Show
                      when={safeImage()}
                      fallback={
                        <>
                          <Icon name="pointer" size="sm" />
                          <span class="companion-bar__chip-name">{chipLabel()}</span>
                        </>
                      }
                    >
                      {(img) => (
                        <button
                          type="button"
                          class="companion-bar__chip-preview-btn"
                          aria-label={t("companion.bar.contextPreview", { label: chipLabel() })}
                          aria-expanded={previewChipId() === chip.id ? "true" : "false"}
                          onClick={() => {
                            const nextId = previewChipId() === chip.id ? null : chip.id;
                            setPreviewChipId(nextId);
                            if (nextId !== null) setHistoryOpen(false);
                          }}
                        >
                          <img
                            class="companion-bar__thumb"
                            src={`data:${img().mediaType};base64,${img().base64}`}
                            alt=""
                          />
                          <span class="companion-bar__chip-name">{chipLabel()}</span>
                        </button>
                      )}
                    </Show>
                    <IconButton
                      icon="x"
                      label={t("companion.bar.contextRemove")}
                      onClick={() => {
                        if (previewChipId() === chip.id) setPreviewChipId(null);
                        void bridge?.act({ type: "pickerRemoveContext", id: chip.id });
                      }}
                    />
                  </span>
                );
              }}
            </For>
            <Show when={pickerState()?.capturing === true}>
              <span class="companion-bar__chip">
                <Spinner size="sm" />
                <span class="companion-bar__chip-name">{t("companion.bar.capturing")}</span>
              </span>
            </Show>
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

        <Show when={previewChip()}>
          {(chip) => (
            <div class="companion-bar__preview">
              <div class="companion-bar__preview-head">
                <span class="companion-bar__chip-name">{formatChipLabel(chip())}</span>
                <IconButton
                  icon="x"
                  label={t("companion.bar.close")}
                  onClick={() => setPreviewChipId(null)}
                />
              </div>
              <Show when={chip().image}>
                {(img) => (
                  <img
                    class="companion-bar__preview-img"
                    src={`data:${img().mediaType};base64,${img().base64}`}
                    alt={escapeControls(chip().label || chip().appName || "")}
                  />
                )}
              </Show>
            </div>
          )}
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
            onCompositionStart={() => {
              setPendingAutoSubmitIds(null);
              setComposing(true);
            }}
            onCompositionEnd={(event) => {
              setComposing(false);
              setDraft(event.currentTarget.value);
            }}
            onInput={(event) => {
              setPendingAutoSubmitIds(null);
              setDraft(event.currentTarget.value);
            }}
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
          align="start"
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
                  setPendingAutoSubmitIds(null);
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

        <Show when={isPinned() && history().length > 0}>
          <section class="companion-bar__history">
            <button
              type="button"
              class="companion-bar__history-toggle"
              aria-expanded={historyOpen() ? "true" : "false"}
              onClick={() => {
                const nextOpen = !historyOpen();
                setHistoryOpen(nextOpen);
                if (nextOpen) setPreviewChipId(null);
              }}
            >
              <Icon name={historyOpen() ? "chevron-down" : "chevron-right"} size="sm" />
              <span>{t("companion.bar.previousReplies", { count: history().length })}</span>
            </button>
            <Show when={historyOpen()}>
              <div class="companion-bar__history-list">
                <For each={history()}>
                  {(turn) => (
                    <article class="companion-bar__history-item">
                      <Show when={turn.prompt}>
                        <div class="companion-bar__history-prompt">{turn.prompt}</div>
                      </Show>
                      <div class="companion-bar__reply-body companion-bar__history-reply">
                        <Markdown text={turn.replyText} headingBase={4} />
                      </div>
                    </article>
                  )}
                </For>
              </div>
            </Show>
          </section>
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
                          : (bots().find((b) => b.id === reply().botId)?.name ??
                            activeBot()?.name ??
                            "Neha"))}
                  </span>
                </span>
                <div class="companion-bar__reply-tools">
                  <Show when={reply().text.trim() !== ""}>
                    <IconButton
                      icon={replyCopy.state() === "copied" ? "check" : "copy"}
                      label={
                        replyCopy.state() === "copied"
                          ? t("companion.bar.copied")
                          : t("companion.bar.copy")
                      }
                      onClick={() => void replyCopy.copy(reply().text)}
                    />
                  </Show>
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
                </div>
              </div>

              <span class="sr-only" aria-live="polite">
                {replyCopy.state() === "copied" ? t("companion.bar.copied") : ""}
              </span>

              <Show when={reply().text}>
                <div class="companion-bar__reply-body" ref={replyBodyRef}>
                  <Markdown text={reply().text} headingBase={4} />
                </div>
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
