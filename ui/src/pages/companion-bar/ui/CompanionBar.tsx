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
import {
  closeDictationAudioContext,
  createDictationRecorder,
  type DictationRecorder,
  DictationRecorderError,
  insertDictationText,
  openDictationAudioContext,
  SILENCE_PEAK_THRESHOLD,
} from "@/shared/dictation";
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

const VOICE_PHASE_KEYS: Record<string, MessageKey> = {
  idle: "companion.bar.voicePhase.idle",
  connecting: "companion.bar.voicePhase.connecting",
  listening: "companion.bar.voicePhase.listening",
  thinking: "companion.bar.voicePhase.thinking",
  speaking: "companion.bar.voicePhase.speaking",
  working: "companion.bar.voicePhase.working",
  waiting: "companion.bar.voicePhase.waiting",
  failed: "companion.bar.voicePhase.failed",
  closed: "companion.bar.voicePhase.closed",
};

const ALLOWED_RASTER_TYPES = new Set(["image/png", "image/jpeg", "image/webp"]);
const MAX_ATTACHMENT_BYTES = 16 * 1024 * 1024;
const MAX_DICTATION_AUDIO_BYTES = 8 * 1024 * 1024;
const MAX_DICTATION_MS = 5 * 60_000;
const ATTACHMENT_PREVIEW_ID = "__attachment__";

function readFileAsBase64(file: File): Promise<CompanionAttachment | null> {
  if (!ALLOWED_RASTER_TYPES.has(file.type) || file.size > MAX_ATTACHMENT_BYTES) {
    return Promise.resolve(null);
  }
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

function readBlobAsBase64(blob: Blob): Promise<string | null> {
  if (blob.size === 0 || blob.size > MAX_DICTATION_AUDIO_BYTES) {
    return Promise.resolve(null);
  }
  return new Promise((resolve) => {
    const reader = new FileReader();
    reader.onload = () => {
      const result = typeof reader.result === "string" ? reader.result : "";
      const comma = result.indexOf(",");
      resolve(comma >= 0 ? result.slice(comma + 1) : null);
    };
    reader.onerror = () => resolve(null);
    reader.readAsDataURL(blob);
  });
}

function formatDictationElapsed(ms: number): string {
  const totalSeconds = Math.max(0, Math.floor(ms / 1000));
  const minutes = Math.floor(totalSeconds / 60);
  const seconds = totalSeconds % 60;
  return `${minutes}:${seconds < 10 ? "0" : ""}${seconds}`;
}

interface RetrySendPayload {
  requestId: string;
  botId: string;
  text: string;
  attachment: CompanionAttachment | null;
  contexts: CompanionContextChip[];
}

interface RetainedDictationTake {
  base64: string;
  mimeType: string;
  durationMs: number;
}

interface DictationNotice {
  message: string;
  kind: string;
  retryable: boolean;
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
  const [stopping, setStopping] = createSignal(false);
  const [previewChipId, setPreviewChipId] = createSignal<string | null>(null);
  const [historyOpen, setHistoryOpen] = createSignal(false);
  const [dropActive, setDropActive] = createSignal(false);
  const [lastSentPrompt, setLastSentPrompt] = createSignal("");
  const [failedRetryPayload, setFailedRetryPayload] = createSignal<RetrySendPayload | null>(null);
  const [dictationPhase, setDictationPhase] = createSignal<
    "idle" | "starting" | "recording" | "transcribing"
  >("idle");
  const [dictationElapsedMs, setDictationElapsedMs] = createSignal(0);
  const [dictationLevel, setDictationLevel] = createSignal(0);
  const [dictationNotice, setDictationNotice] = createSignal<DictationNotice | null>(null);
  const [pendingAutoSubmitIds, setPendingAutoSubmitIds] = createSignal<ReadonlySet<string> | null>(
    null,
  );
  let lastReportedDrafting = false;
  let lastReportedDictating = false;
  let lastBarDictationCancelSeq = -1;
  let lastSyncedHeight = 0;
  let composingNow = false;
  let cleanupBarDrag: (() => void) | null = null;
  let dragDepth = 0;
  let dictationGen = 0;
  let dictationRecorder: DictationRecorder | null = null;
  let dictationTimer: ReturnType<typeof setInterval> | null = null;
  let dictationStartedAt = 0;
  let activeDictationId: string | null = null;
  let retainedAudioTake: RetainedDictationTake | null = null;
  let dictationSeq = 0;
  // A held Ctrl/Cmd+D press ends its in-bar dictation when the key comes up.
  let dictationHold = false;
  let dictationHeardSpeech = false;
  let replyBodyRef: HTMLDivElement | undefined;
  const replyCopy = createCopyFeedback({
    fallbackElement: () => replyBodyRef,
  });

  function clearDictationTimer() {
    if (dictationTimer !== null) {
      clearInterval(dictationTimer);
      dictationTimer = null;
    }
  }

  function syncInputHeight() {
    if (!inputRef) return;
    inputRef.style.height = "auto";
    const nextHeight = Math.min(120, Math.max(28, inputRef.scrollHeight));
    inputRef.style.height = `${nextHeight}px`;
  }

  function cancelDictation(options: { notifyMain?: boolean; keepNotice?: boolean } = {}) {
    dictationHold = false;
    dictationHeardSpeech = false;
    dictationGen += 1;
    clearDictationTimer();
    const rec = dictationRecorder;
    dictationRecorder = null;
    const pendingId = activeDictationId;
    activeDictationId = null;
    retainedAudioTake = null;
    setDictationPhase("idle");
    setDictationElapsedMs(0);
    setDictationLevel(0);
    if (!options.keepNotice) setDictationNotice(null);
    if (rec) {
      void rec.cancel().catch(() => {});
    }
    if (options.notifyMain && pendingId) {
      void bridge?.act({ type: "cancelDictation", requestId: pendingId });
    }
  }

  function resetHiddenSession() {
    cancelDictation({ notifyMain: false });
    setPendingAutoSubmitIds(null);
    setPreviewChipId(null);
    setHistoryOpen(false);
    setLastSentPrompt("");
    setFailedRetryPayload(null);
    setStopping(false);
    lastSyncedHeight = 0;
    dragDepth = 0;
    setDropActive(false);
  }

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

  createEffect(
    () => dictationPhase() !== "idle",
    (active) => {
      if (active === lastReportedDictating) return;
      lastReportedDictating = active;
      void bridge?.act({ type: "setBarDictating", active });
    },
  );

  onCleanup(() => {
    cleanupBarDrag?.();
    cleanupBarDrag = null;
    dictationHold = false;
    dictationGen += 1;
    activeDictationId = null;
    retainedAudioTake = null;
    clearDictationTimer();
    const rec = dictationRecorder;
    dictationRecorder = null;
    rec?.dispose();
    if (lastReportedDrafting) {
      lastReportedDrafting = false;
      void bridge?.act({ type: "setBarDrafting", active: false });
    }
    if (lastReportedDictating) {
      lastReportedDictating = false;
      void bridge?.act({ type: "setBarDictating", active: false });
    }
  });

  let shellRef: HTMLDivElement | undefined;
  let inputRef: HTMLTextAreaElement | undefined;
  let botBtnRef: HTMLButtonElement | undefined;
  let spaceBtnRef: HTMLButtonElement | undefined;
  let botMenuPanelRef: HTMLDivElement | undefined;
  let spaceMenuPanelRef: HTMLDivElement | undefined;

  function measureNaturalReplyHeight(replyEl: HTMLElement): number {
    const style = getComputedStyle(replyEl);
    const padTop = Number.parseFloat(style.paddingTop || "0") || 0;
    const padBottom = Number.parseFloat(style.paddingBottom || "0") || 0;
    const borderTop = Number.parseFloat(style.borderTopWidth || "0") || 0;
    const borderBottom = Number.parseFloat(style.borderBottomWidth || "0") || 0;
    const parsedGap = Number.parseFloat(style.rowGap || "8");
    const gap = Number.isFinite(parsedGap) ? parsedGap : 8;
    const bodyCap = previewItem() ? 120 : historyOpen() ? 132 : 260;

    let inner = 0;
    let visibleCount = 0;
    for (const child of Array.from(replyEl.children) as HTMLElement[]) {
      if (child.classList.contains("sr-only")) continue;
      if (child === replyBodyRef) {
        inner += Math.min(bodyCap, Math.ceil(Math.max(child.offsetHeight, child.scrollHeight)));
      } else {
        inner += Math.ceil(Math.max(child.offsetHeight, child.scrollHeight));
      }
      visibleCount += 1;
    }
    if (visibleCount > 1) inner += (visibleCount - 1) * gap;
    return Math.ceil(padTop + padBottom + borderTop + borderBottom + inner);
  }

  function measureNaturalShellHeight(): number {
    if (!shellRef) return 0;
    const children = Array.from(shellRef.children) as HTMLElement[];
    if (children.length === 0) return Math.ceil(shellRef.getBoundingClientRect().height);
    const parsedGap = Number.parseFloat(getComputedStyle(shellRef).rowGap || "8");
    const gap = Number.isFinite(parsedGap) ? parsedGap : 8;
    let total = 0;
    let measuredAny = false;
    for (const child of children) {
      if (child.classList.contains("companion-bar__reply")) {
        const replyNatural = measureNaturalReplyHeight(child);
        if (replyNatural > 0) measuredAny = true;
        total += replyNatural;
      } else {
        const height = Math.ceil(
          Math.max(child.offsetHeight, child.scrollHeight, child.getBoundingClientRect().height),
        );
        if (height > 0) measuredAny = true;
        total += height;
      }
    }
    if (!measuredAny) return Math.ceil(shellRef.getBoundingClientRect().height);
    if (children.length > 1) total += (children.length - 1) * gap;
    return total;
  }

  function syncWindowHeight() {
    if (!bridge || !shellRef) return;
    let measured = measureNaturalShellHeight() + 24;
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
    if (measured === lastSyncedHeight) return;
    lastSyncedHeight = measured;
    void bridge.act({ type: "resizeBar", height: measured });
  }

  createEffect(
    () => bridge,
    (activeBridge) => {
      if (!activeBridge) return;
      let active = true;
      let receivedPush = false;
      let prevState: CompanionState | null = null;
      void activeBridge.getState().then((initial) => {
        if (active && !receivedPush && initial) {
          prevState = initial;
          setState(initial);
        }
      });
      const stop = activeBridge.onState((next) => {
        if (!active) return;
        receivedPush = true;
        const prev = prevState;
        prevState = next;
        setState(next);
        const spaceChanged = prev?.activeSpaceKey !== next.activeSpaceKey;
        if (spaceChanged || !next.signedIn) {
          resetHiddenSession();
        } else if (prev?.barVisible === true && next.barVisible === false) {
          resetHiddenSession();
        } else if (prev?.barVisible !== true && next.barVisible === true) {
          lastSyncedHeight = 0;
          syncWindowHeight();
        }
        if (spaceChanged || (!next.barSubmitting && next.reply?.status !== "sending")) {
          setSending(false);
        }
        if (
          !next.reply ||
          next.reply.requestId !== prev?.reply?.requestId ||
          next.reply.status === "done" ||
          next.reply.status === "error" ||
          next.reply.status === "waiting"
        ) {
          setStopping(false);
        }
        if (next.reply?.status === "done" || next.reply?.status === "waiting") {
          setFailedRetryPayload(null);
        }
        // Consume matching in-bar dictation transcription result.
        const dict = next.dictation;
        if (dict && activeDictationId && dict.requestId === activeDictationId) {
          if (dict.status === "done") {
            activeDictationId = null;
            retainedAudioTake = null;
            setDictationPhase("idle");
            setDictationNotice(null);
            const currentText = inputRef?.value ?? draft();
            const inserted = insertDictationText(
              currentText,
              dict.text,
              inputRef?.selectionStart ?? null,
              inputRef?.selectionEnd ?? null,
            );
            setDraft(inserted.value);
            if (inputRef) {
              inputRef.value = inserted.value;
              syncInputHeight();
              inputRef.focus();
              try {
                inputRef.setSelectionRange(inserted.caret, inserted.caret);
              } catch {
                // Ignore selection errors in non-focused environments.
              }
            }
            void activeBridge.act({ type: "cancelDictation", requestId: dict.requestId });
          } else if (dict.status === "error") {
            activeDictationId = null;
            setDictationPhase("idle");
            const kind = dict.errorKind ?? "upstream";
            const message =
              kind === "no-model"
                ? t("companion.bar.dictateNoModel")
                : dict.error && dict.error.trim() !== ""
                  ? dict.error
                  : t("companion.bar.dictateFailed");
            setDictationNotice({
              message,
              kind,
              retryable: dict.retryable && retainedAudioTake !== null,
            });
            void activeBridge.act({ type: "cancelDictation", requestId: dict.requestId });
          }
        }
      });
      return () => {
        active = false;
        stop();
      };
    },
  );

  const isImeEvent = (event: KeyboardEvent) =>
    composingNow || composing() || event.isComposing || event.keyCode === 229;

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
      if (
        (event.metaKey || event.ctrlKey) &&
        !event.shiftKey &&
        !event.altKey &&
        event.key.toLowerCase() === "d"
      ) {
        if (dictationHold || voiceActive()) {
          event.preventDefault();
          return;
        }
        if (
          !event.repeat &&
          !isImeEvent(event) &&
          draft() === "" &&
          dictationPhase() === "idle" &&
          state()?.voice?.canDictate !== false &&
          activeBot()
        ) {
          event.preventDefault();
          dictationHold = true;
          void startInBarDictation();
          return;
        }
      }
      if (event.key !== "Escape" || isImeEvent(event)) return;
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
      if (previewItem()) {
        setPreviewChipId(null);
        return;
      }
      if (dictationPhase() !== "idle") {
        cancelDictation({ notifyMain: true });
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
    const onGlobalKeyUp = (event: KeyboardEvent) => {
      if (!dictationHold) return;
      if (event.key.toLowerCase() !== "d" && event.key !== "Meta" && event.key !== "Control")
        return;
      dictationHold = false;
      // A failed start (no Model, permission) leaves the phase idle with its
      // notice: releasing the key only drops the hold, never the notice.
      const phase = dictationPhase();
      if (phase === "recording") void finishInBarDictation();
      else if (phase === "starting") cancelDictation({ notifyMain: true });
    };
    const onGlobalBlur = () => {
      if (!dictationHold) return;
      dictationHold = false;
      if (dictationPhase() === "transcribing") return;
      if (dictationPhase() === "recording" && dictationHeardSpeech) {
        // Focus moved after the reader had already spoken: finish the take
        // and let it transcribe instead of throwing the words away.
        void finishInBarDictation();
      } else {
        cancelDictation({ notifyMain: true });
      }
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
    window.addEventListener("keyup", onGlobalKeyUp);
    window.addEventListener("blur", onGlobalBlur);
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
      window.removeEventListener("keyup", onGlobalKeyUp);
      window.removeEventListener("blur", onGlobalBlur);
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
  const previewItem = createMemo(
    (): {
      id: string;
      label: string;
      alt: string;
      image: { mediaType: string; base64: string };
    } | null => {
      const id = previewChipId();
      if (!id) return null;
      if (id === ATTACHMENT_PREVIEW_ID) {
        const att = attachment();
        if (!att || !ALLOWED_RASTER_TYPES.has(att.mediaType)) return null;
        return {
          id: ATTACHMENT_PREVIEW_ID,
          label: att.name,
          alt: att.name,
          image: { mediaType: att.mediaType, base64: att.base64 },
        };
      }
      const match = contexts().find((chip) => chip.id === id) ?? null;
      if (!match?.image || !ALLOWED_RASTER_TYPES.has(match.image.mediaType)) {
        return null;
      }
      const label =
        match.appName && match.label && match.label !== match.appName
          ? `${match.appName} · ${match.label}`
          : match.label || match.windowTitle || match.appName;
      return {
        id: match.id,
        label,
        alt: match.label || match.appName || "",
        image: { mediaType: match.image.mediaType, base64: match.image.base64 },
      };
    },
  );
  const activeBot = createMemo(() => {
    const list = bots();
    if (list.length === 0) return null;
    const id = state()?.activeBotId;
    return list.find((bot) => bot.id === id) ?? list[0] ?? null;
  });

  const voice = createMemo(() => state()?.voice ?? null);
  // A failed or closed call is not a live call: its controls retire and the
  // start button returns for a retry. Keep the failure phase visible only for
  // the calm ended notice.
  const voiceActive = createMemo(() => {
    const current = voice();
    return current?.active === true && current.phase !== "failed" && current.phase !== "closed";
  });
  const voiceEnded = createMemo(() => {
    const current = voice();
    return current !== null && (current.phase === "failed" || current.phase === "closed");
  });
  const voiceBot = createMemo(() => {
    const id = voice()?.botId;
    if (!id) return activeBot();
    return bots().find((bot) => bot.id === id) ?? null;
  });
  const voiceBotName = () => {
    const named = voice()?.botName?.trim();
    if (named) return named;
    return voiceBot()?.name ?? activeBot()?.name ?? "Neha";
  };
  const voiceSpaceLabel = () => voice()?.spaceLabel?.trim() ?? "";
  const voicePhaseLabel = () => {
    const phase = voice()?.phase ?? "";
    return t(VOICE_PHASE_KEYS[phase] ?? "companion.bar.voicePhase.active");
  };

  // A live call owns the microphone and speakers; an in-bar dictation started
  // before the call must retire instead of recording alongside it.
  createEffect(
    () => ({ active: voiceActive(), phase: dictationPhase() }),
    ({ active, phase }) => {
      if (active && phase !== "idle") cancelDictation({ notifyMain: true });
    },
  );

  // A call started from the Orb or a Space page reaches the Bar before its
  // active-call snapshot does; retire the in-bar recorder on that signal.
  createEffect(
    () => ({ seq: state()?.barDictationCancelSeq ?? 0, phase: dictationPhase() }),
    ({ seq, phase }) => {
      if (seq === lastBarDictationCancelSeq) return;
      lastBarDictationCancelSeq = seq;
      if (phase !== "idle") cancelDictation({ notifyMain: true });
    },
  );

  const visibleReply = createMemo(() => {
    const reply = state()?.reply ?? null;
    if (!reply || reply.status === "idle") return null;
    const bot = activeBot();
    if (reply.botId && bot && reply.botId !== bot.id) return null;
    return reply;
  });

  const waitingBot = createMemo(() => {
    if (visibleReply() !== null) return null;
    const current = activeBot();
    if (current && (current.waiting > 0 || current.state === "waiting")) return current;
    return bots().find((bot) => bot.waiting > 0 || bot.state === "waiting") ?? null;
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
        picker.permissions.checked === true &&
        !picker.permissions.screenRecording
      ) {
        return {
          text: t("companion.bar.pickerScreenRecording"),
          tone: "error",
          settingsKind: "screenRecording",
        };
      }
      if (
        state()?.platform === "darwin" &&
        picker.active &&
        picker.permissions.supported &&
        picker.permissions.checked === true &&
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
      att: attachment(),
    }),
    ({ id, chips, att }) => {
      if (id === null) return;
      if (id === ATTACHMENT_PREVIEW_ID) {
        if (!att) setPreviewChipId(null);
        return;
      }
      if (!chips.some((chip) => chip.id === id)) {
        setPreviewChipId(null);
      }
    },
  );

  createEffect(
    () =>
      [
        draft(),
        attachment(),
        contexts().length,
        previewItem()?.id ?? null,
        history().length,
        historyOpen(),
        dictationPhase(),
        dictationNotice(),
        waitingBot()?.id ?? null,
        pickerState()?.capturing === true,
        pickerNotice(),
        menuOpen(),
        spaceMenuOpen(),
        visibleReply(),
      ] as const,
    () => {
      // Re-measure when chips, notices, menus, dictation, or the reply card change.
      queueMicrotask(() => syncWindowHeight());
    },
  );

  function selectBot(botId: string) {
    setMenuOpen(false);
    setPendingAutoSubmitIds(null);
    setFailedRetryPayload(null);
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

  async function dispatchDictationTake(take: RetainedDictationTake) {
    if (!bridge) return;
    const bot = activeBot();
    const requestId = `dict-${Date.now()}-${++dictationSeq}`;
    activeDictationId = requestId;
    retainedAudioTake = take;
    setDictationNotice(null);
    setDictationPhase("transcribing");
    try {
      const res = await bridge.act({
        type: "transcribeDictation",
        requestId,
        botId: bot?.id,
        audioBase64: take.base64,
        mimeType: take.mimeType,
        durationMs: take.durationMs,
      });
      if (!res?.ok && activeDictationId === requestId) {
        activeDictationId = null;
        setDictationPhase("idle");
        setDictationNotice({
          message: t("companion.bar.dictateFailed"),
          kind: "upstream",
          retryable: true,
        });
      }
    } catch {
      if (activeDictationId === requestId) {
        activeDictationId = null;
        setDictationPhase("idle");
        setDictationNotice({
          message: t("companion.bar.dictateFailed"),
          kind: "upstream",
          retryable: true,
        });
      }
    }
  }

  async function startInBarDictation() {
    if (!bridge || !activeBot() || dictationPhase() !== "idle" || voiceActive()) return;
    const primed = openDictationAudioContext();
    const gen = ++dictationGen;
    setDictationNotice(null);
    setDictationElapsedMs(0);
    setDictationLevel(0);
    dictationHeardSpeech = false;
    retainedAudioTake = null;
    setDictationPhase("starting");
    // Notify the desktop shell before `getUserMedia` can pop macOS's TCC dialog
    // so the focus loss never triggers blur auto-dismiss.
    lastReportedDictating = true;
    try {
      await bridge.act({ type: "setBarDictating", active: true });
    } catch {
      // Proceed even if state sync fails; local phase guard still prevents re-entry.
    }
    if (gen !== dictationGen) {
      closeDictationAudioContext(primed);
      return;
    }
    let rec: DictationRecorder;
    try {
      rec = createDictationRecorder({
        ...(primed ? { audioContext: primed } : {}),
        onLevel: (level) => {
          if (gen === dictationGen && dictationPhase() === "recording") {
            if (level >= SILENCE_PEAK_THRESHOLD) dictationHeardSpeech = true;
            setDictationLevel(level);
          }
        },
        onInterrupted: (failure) => {
          if (gen !== dictationGen || dictationRecorder !== rec) return;
          if (dictationPhase() !== "recording") return;
          if (failure === null) {
            void finishInBarDictation();
            return;
          }
          dictationRecorder = null;
          dictationHold = false;
          dictationHeardSpeech = false;
          clearDictationTimer();
          setDictationLevel(0);
          setDictationPhase("idle");
          setDictationNotice({
            message: t("companion.bar.dictateFailed"),
            kind: "recording",
            retryable: false,
          });
          void rec.cancel().catch(() => {});
        },
      });
    } catch {
      closeDictationAudioContext(primed);
      if (gen === dictationGen) {
        setDictationPhase("idle");
        setDictationNotice({
          message: t("companion.bar.dictateFailed"),
          kind: "recording",
          retryable: false,
        });
      }
      return;
    }
    dictationRecorder = rec;
    try {
      await rec.start();
    } catch (error) {
      if (dictationRecorder === rec) dictationRecorder = null;
      void rec.cancel().catch(() => {});
      if (gen !== dictationGen) return;
      setDictationPhase("idle");
      const isPerm =
        (error instanceof DictationRecorderError && error.kind === "permission") ||
        (typeof error === "object" &&
          error !== null &&
          "name" in error &&
          (error.name === "NotAllowedError" || error.name === "SecurityError"));
      setDictationNotice({
        message: isPerm ? t("companion.bar.dictatePermission") : t("companion.bar.dictateFailed"),
        kind: isPerm ? "permission" : "recording",
        retryable: false,
      });
      return;
    }
    if (gen !== dictationGen) {
      if (dictationRecorder === rec) dictationRecorder = null;
      void rec.cancel().catch(() => {});
      return;
    }
    dictationStartedAt = Date.now();
    setDictationPhase("recording");
    clearDictationTimer();
    dictationTimer = setInterval(() => {
      if (gen !== dictationGen || dictationPhase() !== "recording") return;
      const elapsed = Math.max(0, Date.now() - dictationStartedAt);
      setDictationElapsedMs(elapsed);
      if (elapsed >= MAX_DICTATION_MS) void finishInBarDictation();
    }, 100);
  }

  async function finishInBarDictation() {
    if (dictationPhase() !== "recording") return;
    dictationHold = false;
    dictationHeardSpeech = false;
    const gen = dictationGen;
    const rec = dictationRecorder;
    dictationRecorder = null;
    clearDictationTimer();
    setDictationLevel(0);
    if (!rec) {
      setDictationPhase("idle");
      return;
    }
    setDictationPhase("transcribing");
    let take: Awaited<ReturnType<DictationRecorder["stop"]>>;
    try {
      take = await rec.stop();
    } catch {
      if (gen !== dictationGen) return;
      setDictationPhase("idle");
      setDictationNotice({
        message: t("companion.bar.dictateFailed"),
        kind: "recording",
        retryable: false,
      });
      return;
    }
    if (gen !== dictationGen) return;
    if (take.silent) {
      setDictationPhase("idle");
      setDictationNotice({
        message: t("companion.bar.dictateSilent"),
        kind: "silent",
        retryable: false,
      });
      return;
    }
    if (take.blob.size > MAX_DICTATION_AUDIO_BYTES) {
      setDictationPhase("idle");
      setDictationNotice({
        message: t("companion.bar.dictateTooLarge"),
        kind: "too-large",
        retryable: false,
      });
      return;
    }
    const base64 = await readBlobAsBase64(take.blob);
    if (gen !== dictationGen) return;
    if (!base64) {
      setDictationPhase("idle");
      setDictationNotice({
        message: t("companion.bar.dictateFailed"),
        kind: "recording",
        retryable: false,
      });
      return;
    }
    await dispatchDictationTake({
      base64,
      mimeType: take.mimeType,
      durationMs: take.durationMs,
    });
  }

  function toggleInBarDictation() {
    if (voiceActive()) return;
    const phase = dictationPhase();
    if (phase === "recording") {
      void finishInBarDictation();
      return;
    }
    if (phase === "starting" || phase === "transcribing") {
      cancelDictation({ notifyMain: true });
      return;
    }
    void startInBarDictation();
  }

  async function sendPayload(payload: Omit<RetrySendPayload, "requestId">) {
    if (!bridge || sending()) return;
    if (payload.text === "" && !payload.attachment && payload.contexts.length === 0) return;
    if (dictationPhase() !== "idle") cancelDictation({ notifyMain: true });
    const requestId = `cmp-${Date.now()}-${++dictationSeq}`;
    setSending(true);
    setStopping(false);
    setPendingAutoSubmitIds(null);
    setPreviewChipId(null);
    setDictationNotice(null);
    setFailedRetryPayload({
      requestId,
      botId: payload.botId,
      text: payload.text,
      attachment: payload.attachment,
      contexts: payload.contexts,
    });
    if (payload.text !== "") {
      setLastSentPrompt(payload.text);
    }
    // Dispatch `sendMessage` before clearing the local draft so the desktop
    // shell atomically transitions `barDrafting` -> `barSubmitting` without
    // broadcasting an empty gap frame to the companion orb.
    const sendPromise = bridge.act({
      type: "sendMessage",
      botId: payload.botId,
      text: payload.text,
      attachment: payload.attachment,
      contexts: payload.contexts,
      requestId,
    });
    setDraft("");
    setDraftingLatched(false);
    if (inputRef) {
      inputRef.value = "";
      syncInputHeight();
    }
    setAttachment(null);
    try {
      const res = await sendPromise;
      if (!res?.ok) {
        setSending(false);
        if (payload.contexts.length === 0) {
          setFailedRetryPayload(null);
        }
        setDraft(payload.text);
        if (inputRef) {
          inputRef.value = payload.text;
          syncInputHeight();
        }
        if (payload.attachment) setAttachment(payload.attachment);
      }
    } catch {
      setSending(false);
      if (payload.contexts.length === 0) {
        setFailedRetryPayload(null);
      }
      setDraft(payload.text);
      if (inputRef) {
        inputRef.value = payload.text;
        syncInputHeight();
      }
      if (payload.attachment) setAttachment(payload.attachment);
    }
  }

  async function submit() {
    const bot = activeBot();
    const text = (inputRef?.value ?? draft()).trim();
    const file = attachment();
    const selectedContexts = contexts();
    if (!bot) return;
    await sendPayload({
      botId: bot.id,
      text,
      attachment: file,
      contexts: selectedContexts,
    });
  }

  async function handleStopReply() {
    const current = visibleReply();
    if (!bridge || !current || stopping()) return;
    setStopping(true);
    setFailedRetryPayload(null);
    try {
      const res = await bridge.act({ type: "stopReply", requestId: current.requestId });
      if (!res?.ok) setStopping(false);
    } catch {
      setStopping(false);
    }
  }

  function handleKeyDown(event: KeyboardEvent) {
    if (event.key === "Tab" && event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      cycleBot(event.shiftKey ? -1 : 1);
      return;
    }
    if (
      event.key === "ArrowUp" &&
      !event.metaKey &&
      !event.ctrlKey &&
      !event.altKey &&
      !event.shiftKey &&
      !menuOpen() &&
      !spaceMenuOpen() &&
      !isImeEvent(event) &&
      draft() === "" &&
      lastSentPrompt() !== ""
    ) {
      event.preventDefault();
      const recalled = lastSentPrompt();
      setDraft(recalled);
      if (inputRef) {
        inputRef.value = recalled;
        syncInputHeight();
        try {
          inputRef.setSelectionRange(recalled.length, recalled.length);
        } catch {
          // Ignore selection errors.
        }
      }
      return;
    }
    if (event.key === "Enter" && !event.shiftKey && !isImeEvent(event)) {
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
      if (ALLOWED_RASTER_TYPES.has(item.type)) {
        const file = item.getAsFile();
        if (!file) continue;
        event.preventDefault();
        const encoded = await readFileAsBase64(file);
        if (encoded) {
          setFailedRetryPayload(null);
          setAttachment(encoded);
        }
        return;
      }
    }
  }

  function hasFileTransfer(dataTransfer: DataTransfer | null): boolean {
    if (!dataTransfer) return false;
    return Array.from(dataTransfer.types ?? []).includes("Files");
  }

  function handleDragEnter(event: DragEvent) {
    if (!hasFileTransfer(event.dataTransfer)) return;
    event.preventDefault();
    dragDepth += 1;
    setDropActive(true);
  }

  function handleDragOver(event: DragEvent) {
    if (!hasFileTransfer(event.dataTransfer)) return;
    event.preventDefault();
    if (event.dataTransfer) event.dataTransfer.dropEffect = "copy";
  }

  function handleDragLeave(event: DragEvent) {
    if (!dropActive()) return;
    event.preventDefault();
    dragDepth = Math.max(0, dragDepth - 1);
    if (dragDepth === 0) setDropActive(false);
  }

  async function handleDrop(event: DragEvent) {
    event.preventDefault();
    dragDepth = 0;
    setDropActive(false);
    const files = event.dataTransfer?.files;
    if (!files || files.length === 0) return;
    for (const file of Array.from(files)) {
      if (!ALLOWED_RASTER_TYPES.has(file.type)) continue;
      const encoded = await readFileAsBase64(file);
      if (encoded) {
        setFailedRetryPayload(null);
        setAttachment(encoded);
        inputRef?.focus();
        return;
      }
    }
  }

  function handleHeadDoubleClick(event: MouseEvent) {
    if ((event.target as HTMLElement | null)?.closest("button")) return;
    void bridge?.act({ type: "resetBarPosition" });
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
    <main
      class="companion-bar"
      onDragEnter={handleDragEnter}
      onDragOver={handleDragOver}
      onDragLeave={handleDragLeave}
      onDrop={(event) => void handleDrop(event)}
    >
      <div class="companion-bar__shell" ref={shellRef}>
        <div
          class="companion-bar__head"
          role="toolbar"
          aria-label={t("companion.bar.dragHandle")}
          onPointerDown={handleBarDragStart}
          onDblClick={handleHeadDoubleClick}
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
                  <Show
                    when={ALLOWED_RASTER_TYPES.has(att().mediaType)}
                    fallback={
                      <>
                        <Icon name="image" size="sm" />
                        <span class="companion-bar__chip-name">{att().name}</span>
                      </>
                    }
                  >
                    <button
                      type="button"
                      class="companion-bar__chip-preview-btn"
                      aria-label={t("companion.bar.contextPreview", { label: att().name })}
                      aria-expanded={previewChipId() === ATTACHMENT_PREVIEW_ID ? "true" : "false"}
                      onClick={() => {
                        const nextId =
                          previewChipId() === ATTACHMENT_PREVIEW_ID ? null : ATTACHMENT_PREVIEW_ID;
                        setPreviewChipId(nextId);
                        if (nextId !== null) setHistoryOpen(false);
                      }}
                    >
                      <img
                        class="companion-bar__thumb"
                        src={`data:${att().mediaType};base64,${att().base64}`}
                        alt=""
                      />
                      <span class="companion-bar__chip-name">{att().name}</span>
                    </button>
                  </Show>
                  <IconButton
                    icon="x"
                    label={t("companion.bar.attachRemove")}
                    onClick={() => {
                      if (previewChipId() === ATTACHMENT_PREVIEW_ID) setPreviewChipId(null);
                      setAttachment(null);
                    }}
                  />
                </span>
              )}
            </Show>
          </div>
        </Show>

        <Show when={previewItem()}>
          {(item) => (
            <div class="companion-bar__preview">
              <div class="companion-bar__preview-head">
                <span class="companion-bar__chip-name">{escapeControls(item().label)}</span>
                <IconButton
                  icon="x"
                  label={t("companion.bar.close")}
                  onClick={() => setPreviewChipId(null)}
                />
              </div>
              <img
                class="companion-bar__preview-img"
                src={`data:${item().image.mediaType};base64,${item().image.base64}`}
                alt={escapeControls(item().alt)}
              />
            </div>
          )}
        </Show>

        <Show when={dictationPhase() !== "idle"}>
          <div class="companion-bar__dictation">
            <Show
              when={dictationPhase() === "recording"}
              fallback={
                <>
                  <Spinner size="sm" />
                  <span class="companion-bar__dictation-label" role="status" aria-live="polite">
                    {dictationPhase() === "starting"
                      ? t("companion.bar.dictateRecording")
                      : t("companion.bar.dictateTranscribing")}
                  </span>
                </>
              }
            >
              <span class="companion-bar__dictation-dot" aria-hidden="true" />
              <span class="companion-bar__dictation-label" role="status" aria-live="polite">
                {t("companion.bar.dictateRecording")}
              </span>
              <span class="companion-bar__dictation-time" aria-hidden="true">
                {formatDictationElapsed(dictationElapsedMs())}
              </span>
              <span class="companion-bar__dictation-meter" aria-hidden="true">
                <span
                  class="companion-bar__dictation-fill"
                  style={{
                    transform: `scaleX(${Math.max(0.08, Math.min(1, dictationLevel()))})`,
                  }}
                />
              </span>
            </Show>
            <div class="companion-bar__dictation-tools">
              <IconButton
                icon="x"
                label={t("companion.bar.dictateCancel")}
                onClick={() => cancelDictation({ notifyMain: true })}
              />
              <Show when={dictationPhase() === "recording"}>
                <IconButton
                  icon="check"
                  label={t("companion.bar.dictateFinish")}
                  variant="soft"
                  onClick={() => void finishInBarDictation()}
                />
              </Show>
            </div>
          </div>
        </Show>

        <Show when={voiceActive()}>
          <section class="companion-bar__call" aria-label={t("companion.bar.voiceCall")}>
            <div class="companion-bar__call-status">
              <span class="companion-bar__call-bot">{voiceBotName()}</span>
              <span class="companion-bar__call-phase" role="status" aria-live="polite">
                {voicePhaseLabel()}
              </span>
              <Show when={voiceSpaceLabel() !== ""}>
                <span class="companion-bar__call-space">
                  {t("companion.bar.voiceCallSpace", { space: voiceSpaceLabel() })}
                </span>
              </Show>
            </div>
            <div class="companion-bar__call-actions">
              <IconButton
                icon={voice()?.muted === true ? "mic-off" : "mic"}
                label={
                  voice()?.muted === true
                    ? t("companion.bar.voiceUnmute")
                    : t("companion.bar.voiceMute")
                }
                variant="ghost"
                ariaPressed={voice()?.muted === true}
                onClick={() =>
                  void bridge?.act({
                    type: "setVoiceMuted",
                    muted: !(voice()?.muted === true),
                  })
                }
              />
              <IconButton
                icon="phone-off"
                label={t("companion.bar.voiceHangUp")}
                variant="ghost"
                tone="danger"
                onClick={() => void bridge?.act({ type: "stopVoice" })}
              />
            </div>
            <span id="companion-bar-dictation-unavailable" class="sr-only">
              {t("companion.bar.dictateUnavailable")}
            </span>
          </section>
        </Show>

        <Show when={voiceEnded()}>
          <Banner
            tone="warning"
            class="companion-bar__notice"
            action={
              <Button size="sm" onClick={() => void bridge?.act({ type: "openMain" })}>
                {t("companion.bar.openInNeha")}
              </Button>
            }
          >
            {t("companion.bar.voiceEnded")}
          </Banner>
        </Show>

        <div class={`companion-bar__pill${dropActive() ? " is-drop-target" : ""}`}>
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
              composingNow = true;
              setComposing(true);
            }}
            onCompositionEnd={(event) => {
              composingNow = false;
              setComposing(false);
              setFailedRetryPayload(null);
              setDraft(event.currentTarget.value);
              syncInputHeight();
            }}
            onInput={(event) => {
              setPendingAutoSubmitIds(null);
              setFailedRetryPayload(null);
              setDraft(event.currentTarget.value);
              syncInputHeight();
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
            <Show when={state()?.voice?.canDictate !== false}>
              <IconButton
                icon="mic"
                label={t("companion.bar.dictate")}
                variant={
                  dictationPhase() === "recording" || dictationPhase() === "starting"
                    ? "soft"
                    : "ghost"
                }
                ariaPressed={dictationPhase() === "recording" || dictationPhase() === "starting"}
                ariaDescribedBy={voiceActive() ? "companion-bar-dictation-unavailable" : undefined}
                disabled={!activeBot() || voiceActive()}
                onClick={toggleInBarDictation}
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
            <Show when={!canSend() && !voiceActive()}>
              <IconButton
                icon="voice"
                label={t("companion.bar.voice")}
                shape="circle"
                variant="primary"
                class="companion-bar__voice"
                disabled={!activeBot() || state()?.voice?.canVoice === false}
                onClick={() => {
                  const bot = activeBot();
                  if (!bot) return;
                  // A call owns the microphone; retire an in-bar dictation
                  // before asking the main process to start it, instead of
                  // waiting for the first active-call snapshot to arrive.
                  if (dictationPhase() !== "idle") cancelDictation({ notifyMain: true });
                  void bridge?.act({ type: "startVoice", botId: bot.id });
                }}
              />
            </Show>
          </div>
        </div>

        <Show when={dictationNotice()}>
          {(notice) => (
            <Banner
              tone={notice().kind === "silent" ? "warning" : "error"}
              class="companion-bar__notice"
              action={
                <Show
                  when={notice().retryable && retainedAudioTake !== null}
                  fallback={
                    <Show when={notice().kind === "no-model"}>
                      <Button
                        size="sm"
                        onClick={() => {
                          setDictationNotice(null);
                          void bridge?.act({ type: "openSettings" });
                        }}
                      >
                        {t("companion.bar.openSettings")}
                      </Button>
                    </Show>
                  }
                >
                  <Button
                    size="sm"
                    onClick={() => {
                      const take = retainedAudioTake;
                      if (take) void dispatchDictationTake(take);
                    }}
                  >
                    {t("companion.bar.retry")}
                  </Button>
                </Show>
              }
            >
              {notice().message}
            </Banner>
          )}
        </Show>

        <Show when={waitingBot()}>
          {(bot) => (
            <Banner
              tone="warning"
              class="companion-bar__notice"
              action={
                <Button
                  size="sm"
                  onClick={() =>
                    void bridge?.act({
                      type: "openChat",
                      botId: bot().id,
                      chatId: bot().chatId,
                    })
                  }
                >
                  {t("companion.bar.openInNeha")}
                </Button>
              }
            >
              {bot().waiting > 0
                ? t("companion.bar.botWaitingCount", { bot: bot().name, count: bot().waiting })
                : t("companion.bar.botWaiting", { bot: bot().name })}
            </Banner>
          )}
        </Show>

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
                  <span class="companion-bar__menu-avatar">
                    <BotAvatar
                      name={bot.name}
                      picture={bot.picture ?? null}
                      state={bot.state}
                      size="sm"
                      showDot={
                        bot.waiting > 0 || bot.state === "waiting" || bot.state === "working"
                      }
                    />
                  </span>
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
                  <Show
                    when={
                      reply().status === "sending" ||
                      reply().status === "working" ||
                      reply().status === "streaming"
                    }
                  >
                    <IconButton
                      icon="stop"
                      label={t("companion.bar.stop")}
                      disabled={stopping()}
                      onClick={() => void handleStopReply()}
                    />
                  </Show>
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
                {(message) => (
                  <Banner
                    tone="error"
                    action={
                      <Show
                        when={
                          reply().status === "error" &&
                          failedRetryPayload() !== null &&
                          failedRetryPayload()?.requestId === reply().requestId
                            ? failedRetryPayload()
                            : null
                        }
                      >
                        {(retryPayload) => (
                          <Button
                            size="sm"
                            disabled={sending()}
                            onClick={() => {
                              const saved = retryPayload();
                              void sendPayload({
                                botId: saved.botId,
                                text: saved.text,
                                attachment: saved.attachment,
                                contexts: saved.contexts,
                              });
                            }}
                          >
                            {t("companion.bar.retry")}
                          </Button>
                        )}
                      </Show>
                    }
                  >
                    {message()}
                  </Banner>
                )}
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
