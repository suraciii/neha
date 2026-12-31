import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  onCleanup,
  untrack,
} from "solid-js";
import {
  type Bot,
  formatBytes,
  formatOversizedBytes,
  type Group,
  type InFlightMode,
  MAX_FILE_BYTES,
  MAX_FILE_LABEL,
  type Message,
  type MessageRoute,
  type SendOptions,
  type SendOutcome,
  type UploadProgress,
} from "@/shared/api";
import {
  localComputerId,
  resolveDroppedFilePath,
  resolveDroppedFolderPath,
  spacePageBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { registerClientUpdateGuard } from "@/shared/lib/browser";
import { openShortcutLayer } from "@/shared/lib/interaction";
import { type ChatQuote, withChatQuote } from "../../model/chatQuote";
import type { ChatIdentity } from "./identity";

// The composer hook's flat live source. The view builds it from its session
// port; a Group Thread overrides the Conversation fields with its own.
export interface ComposerProps {
  group?: Group | null;
  bot: Bot | null;
  localComputerId?: string | null;
  submitting: boolean;
  draft: string;
  edits: number;
  retiring?: boolean;
  onDraft: (text: string) => void;
  onEdit: (text: string) => void;
  onSend: (
    text: string,
    files: File[],
    route?: MessageRoute,
    inFlightMode?: InFlightMode,
    onSent?: (message: string) => void,
    options?: SendOptions,
  ) => Promise<SendOutcome>;
  quote?: ChatQuote | null;
  quoteRevision?: number;
  onQuote?: (quote: ChatQuote | null) => void;
  conversationId?: string;
  // The composer's own way to tell a known upload failure from a refused
  // Message, and a lost receipt from a delivered Message. Views that mount the
  // hook without them keep the shared Banner path.
  error?: string | null;
  // Whether a send would not leave the client (device offline or a connection
  // that stayed down past the short grace). The draft stays in place and the
  // composer says it was not sent.
  sendBlockedOffline?: () => boolean;
  messages?: Message[];
  onRefreshConversation?: () => Promise<void>;
}

export const MAX_ATTACHMENTS = 10;
const QUOTE_UNDO_MS = 6500;
const UPLOAD_PROGRESS_DELAY_MS = 300;

interface DraftCursor {
  start: number;
  end: number;
  direction: "forward" | "backward" | "none";
}

interface QuoteUndo {
  previous: ChatQuote;
  next: ChatQuote;
  revision: number;
}

// Reports whether `error` is a Space-limit or proxy-413 refusal naming any File
// in `files`, so Chat and Thread composers can own it inline without duplicating
// it in the top Banner or generic Thread failure notice.
export function isAttachmentSizeError(
  error: string | null | undefined,
  files: readonly File[],
): boolean {
  if (!error) return false;
  return files.some((file) => {
    const oversizedSize = formatOversizedBytes(file.size);
    const size = formatBytes(file.size);
    return (
      error ===
        t("error.fileTooLarge", {
          name: file.name,
          size: oversizedSize,
          limit: MAX_FILE_LABEL,
        }) || error === t("error.fileRejectedByProxy", { name: file.name, size })
    );
  });
}

function matchesAttachmentSizeError(
  error: string | null | undefined,
  files: readonly PendingAttachment[],
): boolean {
  return isAttachmentSizeError(
    error,
    files.map((attachment) => attachment.file),
  );
}

// One File the composer has picked but not sent yet. Its id keeps removal and
// slot reconciliation stable, and an image's object URL feeds the thumbnail
// until the File is removed or the visit ends.
export interface PendingAttachment {
  id: string;
  file: File;
  previewUrl: string | null;
}

let pendingSerial = 0;
const releasedAttachments = new WeakSet<PendingAttachment>();

const IMAGE_NAME = /\.(?:avif|bmp|gif|heic|heif|jpe?g|png|svg|webp)$/i;

export function isImageFile(file: File): boolean {
  const declared = file.type.split(";")[0]?.trim().toLowerCase() ?? "";
  if (declared.startsWith("image/")) return true;
  // Browsers leave some images untyped or call them application/octet-stream;
  // their common image suffix still names them so the preview and the
  // text-only Model note keep working.
  if (declared !== "" && declared !== "application/octet-stream") return false;
  return IMAGE_NAME.test(file.name);
}

const SAFE_RASTER_NAME = /\.(?:gif|jpe?g|png|webp)$/i;
const UNSAFE_IMAGE_NAME = /\.(?:avif|bmp|heic|heif|svg)$/i;

// The inline route paints only the safe raster set. Other image formats keep
// their File identity and send unchanged, but show as a file chip rather than
// a broken preview.
export function isSafeRasterPreviewFile(file: File): boolean {
  const declared = file.type.split(";")[0]?.trim().toLowerCase() ?? "";
  if (UNSAFE_IMAGE_NAME.test(file.name)) return false;
  if (
    declared === "image/png" ||
    declared === "image/jpeg" ||
    declared === "image/webp" ||
    declared === "image/gif"
  ) {
    return true;
  }
  if (declared !== "" && declared !== "application/octet-stream") return false;
  return SAFE_RASTER_NAME.test(file.name);
}

function createPendingAttachment(file: File): PendingAttachment {
  pendingSerial += 1;
  let previewUrl: string | null = null;
  if (
    isImageFile(file) &&
    isSafeRasterPreviewFile(file) &&
    typeof URL !== "undefined" &&
    typeof URL.createObjectURL === "function"
  ) {
    try {
      previewUrl = URL.createObjectURL(file);
    } catch {
      previewUrl = null;
    }
  }
  return { id: `pending-${pendingSerial}`, file, previewUrl };
}

export function releasePendingAttachment(attachment: PendingAttachment): void {
  if (
    attachment.previewUrl !== null &&
    typeof URL !== "undefined" &&
    typeof URL.revokeObjectURL === "function" &&
    !releasedAttachments.has(attachment)
  ) {
    releasedAttachments.add(attachment);
    URL.revokeObjectURL(attachment.previewUrl);
  }
}

export function releasePendingAttachments(attachments: readonly PendingAttachment[]): void {
  for (const attachment of attachments) releasePendingAttachment(attachment);
}

// The visit-local parts of one Thread reply. The page owns the text; a Thread
// keeps these beside it so closing or switching that Thread does not silently
// drop an attachment, a mention, or the Message being replied to.
export interface ComposerContext {
  attachments: PendingAttachment[];
  mentions: string[];
  allBots: boolean;
  reply: Message | null;
}

export type ComposerContextField = keyof ComposerContext;
export type ComposerContextRevisions = Record<ComposerContextField, number>;

// The composer's way out when the Bot's Model cannot run but another usable
// Model can be chosen: the draft stays editable, and pressing send opens the
// chooser instead of uploading or writing anything.
export interface ComposerModelChoice {
  /** Whether this send must open the Model chooser instead of sending. */
  needs: () => boolean;
  /** Opens the Model chooser. */
  open: () => void;
}

// A send whose acknowledgement was lost: the Space may have recorded the
// Message. The text and the Message ids already seen let a real read confirm
// it without mistaking an older identical Message for this one.
export interface UnconfirmedDelivery {
  text: string;
  checking: boolean;
  checked: boolean;
  delivered: boolean;
  before: Set<string>;
}

// The per-Thread context as it currently stands. Each field carries its own
// revision so an older view's late send cannot replace a newer attachment,
// mention, or reply while still reconciling a field nobody touched.
export interface ComposerContextSlot {
  context: ComposerContext;
  generation: number;
  revisions: ComposerContextRevisions;
}

export interface ComposerContextAccepted {
  generation: number;
  revision: number;
}

export interface ComposerContextPublishOptions {
  /** A submit-time stash keeps its object URLs until the send settles. */
  revoke?: boolean;
}

export interface ComposerContextKeep {
  current?: () => ComposerContextSlot | undefined;
  publish?: <K extends ComposerContextField>(
    field: K,
    value: ComposerContext[K],
    base: number,
    options?: ComposerContextPublishOptions,
  ) => ComposerContextAccepted | null;
  /** Releases URLs the slot is still holding for an in-flight submit. */
  release?: (attachments: readonly PendingAttachment[]) => void;
  /** Group-visit signal that aborts in-flight Thread uploads on Group leave. */
  signal?: () => AbortSignal;
}

// Whether this window's desktop shell resolves dropped folders into local
// paths. A browser page never learns a folder's path, so only the shell can.
function desktopCanResolveDroppedFolder(): boolean {
  return typeof spacePageBridge()?.resolveDroppedFolderPath === "function";
}

function desktopCanResolveDroppedFile(): boolean {
  return typeof spacePageBridge()?.resolveDroppedFilePath === "function";
}

// The folder in a drop, if there is one. A directory arrives with a
// DataTransfer entry that says so; the zero-byte, typeless File is the shape a
// drop leaves when that entry API is unavailable. When the entry API answered
// for the item, an empty file is a real file and stays an attachment; only an
// unanswered entry falls back to the zero-byte shape.
function droppedFolder(event: DragEvent): File | null {
  const transfer = event.dataTransfer;
  if (!transfer) return null;
  let entriesAnswered = false;
  for (let index = 0; index < transfer.items.length; index += 1) {
    const item = transfer.items[index];
    if (!item) continue;
    const entry = (
      item as DataTransferItem & {
        webkitGetAsEntry?: () => { isDirectory?: boolean } | null;
      }
    ).webkitGetAsEntry?.();
    if (!entry) continue;
    entriesAnswered = true;
    if (entry.isDirectory) return item.getAsFile();
  }
  if (entriesAnswered) return null;
  for (const file of transfer.files) {
    if (file.size === 0 && file.type === "") return file;
  }
  return null;
}

// One mounted Chat's composer state. The page owns the draft and its edit
// count; this owns the visit-local File, Group mentions, and reply target.
export function createComposer(
  props: ComposerProps,
  identity: ChatIdentity,
  onJoinFoot: () => void,
  sendMessage: ComposerProps["onSend"] = props.onSend,
  blocked: () => boolean = () => false,
  keep?: ComposerContextKeep,
  modelChoice?: ComposerModelChoice,
  editsAllowed?: () => boolean,
) {
  // Seed the initial reply parts once; the effect below tracks later slot updates.
  const initialSlot = untrack(() => keep?.current?.());
  let consumedGeneration = initialSlot?.generation ?? 0;
  let fieldRevisions: ComposerContextRevisions = initialSlot?.revisions ?? {
    attachments: 0,
    mentions: 0,
    allBots: 0,
    reply: 0,
  };
  const initialAttachments = initialSlot?.context.attachments ?? [];
  const releaseAttachments = (released: readonly PendingAttachment[]) => {
    if (keep?.release) keep.release(released);
    else releasePendingAttachments(released);
  };
  const [attachments, setAttachmentsSignal] = createSignal<PendingAttachment[]>([
    ...initialAttachments,
  ]);
  const [attachmentNotice, setAttachmentNotice] = createSignal<string | null>(null);
  const [attachmentError, setAttachmentError] = createSignal<string | null>(null);
  const [uploading, setUploading] = createSignal(false);
  const [uploadProgress, setUploadProgress] = createSignal<UploadProgress | null>(null);
  const [uploadingAttachments, setUploadingAttachments] = createSignal<PendingAttachment[]>([]);
  const [brokenPreviewIds, setBrokenPreviewIds] = createSignal<ReadonlySet<string>>(new Set());
  const [dragging, setDragging] = createSignal(false);
  const [mentionOpen, setMentionOpen] = createSignal(false);
  const [mentionQuery, setMentionQuery] = createSignal("");
  const [mentions, setMentionsSignal] = createSignal<string[]>(
    initialSlot?.context.mentions ? [...initialSlot.context.mentions] : [],
  );
  const [allBots, setAllBotsSignal] = createSignal(initialSlot?.context.allBots ?? false);
  const [reply, setReplySignal] = createSignal<Message | null>(initialSlot?.context.reply ?? null);
  // The page owns the quote and its monotonic revision. This controller keeps
  // only the one-shot replacement offer; a late send may clear the exact quote
  // it carried, never a newer selection made while its receipt was in flight.
  const quote = () => (props.group ? null : (props.quote ?? null));
  const [quoteUndo, setQuoteUndo] = createSignal<QuoteUndo | null>(null);
  let quoteUndoTimer: ReturnType<typeof setTimeout> | undefined;
  const sameQuote = (left: ChatQuote, right: ChatQuote) =>
    left.messageId === right.messageId && left.text === right.text && left.offset === right.offset;
  const clearQuoteUndo = () => {
    if (quoteUndoTimer !== undefined) clearTimeout(quoteUndoTimer);
    quoteUndoTimer = undefined;
    setQuoteUndo(null);
  };
  const offerQuoteUndo = (offer: QuoteUndo) => {
    if (quoteUndoTimer !== undefined) clearTimeout(quoteUndoTimer);
    setQuoteUndo(offer);
    quoteUndoTimer = setTimeout(() => {
      quoteUndoTimer = undefined;
      setQuoteUndo(null);
    }, QUOTE_UNDO_MS);
  };
  // Why the last dropped folder did not become a path, when it did not. One
  // quiet line replaces the attachment the drop would otherwise have left.
  const [dropNotice, setDropNotice] = createSignal<string | null>(null);
  // A known upload or oversized-file failure stays beside the draft instead of
  // escaping to the Chat's top Banner. The Chat view reads this to leave the
  // Banner to errors the composer does not own.
  const [sendFailure, setSendFailure] = createSignal<"upload" | "file_too_large" | "send" | null>(
    null,
  );
  // Remembers a composer-owned shell 413 error after the User dismisses or
  // replaces it, so the same stale string does not bounce back into the top Banner.
  const [dismissedError, setDismissedError] = createSignal<string | null>(null);
  let activeUploadAbort: AbortController | null = null;
  let uploadProgressTimer: ReturnType<typeof setTimeout> | undefined;
  let sendSerial = 0;
  const markBrokenPreview = (id: string) => {
    setBrokenPreviewIds((previous) => {
      if (previous.has(id)) return previous;
      const next = new Set(previous);
      next.add(id);
      return next;
    });
  };
  const pruneBrokenPreviews = (keep: (id: string) => boolean) => {
    setBrokenPreviewIds((previous) => {
      let changed = false;
      const next = new Set<string>();
      for (const id of previous) {
        if (keep(id)) next.add(id);
        else changed = true;
      }
      return changed ? next : previous;
    });
  };
  const clearUploadUi = () => {
    if (uploadProgressTimer !== undefined) {
      clearTimeout(uploadProgressTimer);
      uploadProgressTimer = undefined;
    }
    activeUploadAbort = null;
    setUploading(false);
    setUploadProgress(null);
    setUploadingAttachments([]);
  };
  const clearUploadUiFor = (target: AbortController | null) => {
    if (target !== null && activeUploadAbort !== target) return;
    clearUploadUi();
  };
  const cancelUpload = () => {
    activeUploadAbort?.abort();
  };
  const dismissAttachmentError = () => {
    setAttachmentError(null);
    if (sendFailure() === "file_too_large") {
      if (props.error) setDismissedError(props.error);
      setSendFailure(null);
    }
  };
  const dismissSendFailure = () => {
    if (sendFailure() !== "upload" && sendFailure() !== "send") return;
    if (props.error) setDismissedError(props.error);
    setSendFailure(null);
  };
  // A Message whose send receipt never arrived: the draft stays sent, and the
  // reader can ask the record again instead of sending it twice.
  const [unconfirmed, setUnconfirmed] = createSignal<UnconfirmedDelivery | null>(null);
  // A send that never left the client because the device is offline or the
  // connection has stayed down: the draft stays and the composer says so.
  const [sendNote, setSendNote] = createSignal<"offline" | null>(null);
  let sendNoteDraft: string | null = null;
  const clearSendNote = () => {
    if (sendNote() !== null) setSendNote(null);
    sendNoteDraft = null;
  };
  createEffect(
    () => ({ draft: props.draft, note: sendNote() }),
    ({ draft, note }) => {
      if (note === "offline" && sendNoteDraft !== null && draft !== sendNoteDraft) {
        setSendNote(null);
        sendNoteDraft = null;
      }
    },
  );
  // Whether this visit's lost Message is already in the record: a read that
  // ran for the lost receipt may have found it before the reader asks again.
  const recordedMessage = (text: string, before: ReadonlySet<string>) =>
    (props.messages ?? []).some(
      (message) =>
        message.author.kind === "user" &&
        message.text === text &&
        !before.has(message.id) &&
        !message.id.startsWith("optimistic-"),
    );
  let form: HTMLFormElement | undefined;
  let composer: HTMLTextAreaElement | undefined;
  let picker: HTMLInputElement | undefined;
  // Whether the editor's textarea is mounted, so a one-time focus request can
  // wait for it instead of firing into an unmounted field.
  const [mounted, setMounted] = createSignal(false);
  // Read the quote callback and Group state during setup so the ref callback
  // below never creates a lazy prop computation inside the effect phase.
  const quoteCursor = createMemo(() => Boolean(props.onQuote) && !props.group);
  let sendingInFlightCount = 0;
  let draftCursor: DraftCursor = { start: 0, end: 0, direction: "none" };
  const rememberDraftCursor = () => {
    if (!composer || document.activeElement !== composer) return;
    draftCursor = {
      start: composer.selectionStart,
      end: composer.selectionEnd,
      direction: composer.selectionDirection ?? "none",
    };
  };
  const restoreDraftCursor = () => {
    queueMicrotask(() => {
      if (!composer) return;
      composer.focus({ preventScroll: true });
      composer.setSelectionRange(draftCursor.start, draftCursor.end, draftCursor.direction);
    });
  };
  // A native selection in the timeline can blur the field and reset its DOM
  // offsets before the quote action runs. Save the caret on the original
  // pointer press, and on editor gestures only while the editor owns focus.
  const onDocumentPointerDown = () => rememberDraftCursor();
  const detachComposer = (element: HTMLTextAreaElement) => {
    for (const event of ["input", "keyup", "pointerup", "click", "select"] as const) {
      element.removeEventListener(event, rememberDraftCursor);
    }
  };
  const setForm = (element: HTMLFormElement | undefined) => {
    form = element;
  };
  const setComposer = (element: HTMLTextAreaElement | undefined) => {
    if (composer === element) return;
    if (composer) detachComposer(composer);
    composer = element;
    setMounted(composer !== undefined);
    if (composer && quoteCursor() && typeof document !== "undefined") {
      for (const event of ["input", "keyup", "pointerup", "click", "select"] as const) {
        composer.addEventListener(event, rememberDraftCursor);
      }
      document.addEventListener("selectionchange", rememberDraftCursor);
      document.addEventListener("pointerdown", onDocumentPointerDown, true);
    }
  };
  const setPicker = (element: HTMLInputElement | undefined) => {
    picker = element;
  };
  // A Thread view is disposed when the reader closes it, so the reply parts
  // are published as each mutation happens (and again after an async send).
  // Each change carries the slot generation it is based on; a newer view's
  // change makes an old view's late send outcome a no-op instead of a rollback.
  const contextState: ComposerContext = {
    attachments: [...initialAttachments],
    mentions: initialSlot?.context.mentions ? [...initialSlot.context.mentions] : [],
    allBots: initialSlot?.context.allBots ?? false,
    reply: initialSlot?.context.reply ?? null,
  };
  const sameMentions = (left: string[], right: string[]) =>
    left.length === right.length && left.every((id, index) => id === right[index]);
  const sameAttachments = (left: PendingAttachment[], right: PendingAttachment[]) =>
    left.length === right.length && left.every((item, index) => item.id === right[index]?.id);
  const publishField = <K extends ComposerContextField>(
    field: K,
    value: ComposerContext[K],
    options?: ComposerContextPublishOptions,
  ) => {
    if (!keep?.publish) return true;
    const accepted = keep.publish(field, value, fieldRevisions[field], options);
    if (accepted === null) return false;
    fieldRevisions = { ...fieldRevisions, [field]: accepted.revision };
    consumedGeneration = accepted.generation;
    return true;
  };
  const setAttachments = (
    next: PendingAttachment[] | ((current: PendingAttachment[]) => PendingAttachment[]),
    options: ComposerContextPublishOptions = {},
  ): boolean => {
    const value = typeof next === "function" ? next(contextState.attachments) : next;
    const previous = contextState.attachments;
    const changed = !sameAttachments(previous, value);
    contextState.attachments = value;
    setAttachmentsSignal([...value]);
    if (options.revoke !== false) {
      const kept = new Set(value.map((attachment) => attachment.id));
      for (const attachment of previous) {
        if (!kept.has(attachment.id)) releasePendingAttachment(attachment);
      }
    }
    if (changed) return publishField("attachments", value, options);
    return true;
  };
  const rejectOversizedFiles = (files: File[]) => {
    const first = files[0];
    if (!first) return;
    if (files.length === 1) {
      setAttachmentError(
        t("error.fileTooLarge", {
          name: first.name,
          size: formatOversizedBytes(first.size),
          limit: MAX_FILE_LABEL,
        }),
      );
    } else {
      setAttachmentError(
        t("error.filesTooLarge", {
          name: first.name,
          size: formatOversizedBytes(first.size),
          count: files.length,
          limit: MAX_FILE_LABEL,
        }),
      );
    }
  };
  const addFiles = (files: File[]) => {
    if (files.length === 0) return;
    const available = Math.max(0, MAX_ATTACHMENTS - contextState.attachments.length);
    const accepted = files.slice(0, available).map(createPendingAttachment);
    const truncated = files.length > accepted.length;
    if (accepted.length > 0) {
      for (const attachment of accepted) {
        if (isImageFile(attachment.file) && !isSafeRasterPreviewFile(attachment.file)) {
          markBrokenPreview(attachment.id);
        }
      }
      setAttachments([...contextState.attachments, ...accepted]);
    }
    setAttachmentNotice(truncated ? t("chat.attachments.limit") : null);
  };
  const admitFiles = (files: File[]) => {
    if (uploading() || files.length === 0) return;
    setAttachmentError(null);
    if (sendFailure() === "file_too_large") {
      if (props.error) setDismissedError(props.error);
      setSendFailure(null);
    }
    const normal: File[] = [];
    const oversized: File[] = [];
    for (const file of files) {
      if (file.size > MAX_FILE_BYTES) oversized.push(file);
      else normal.push(file);
    }
    if (normal.length > 0) addFiles(normal);
    if (oversized.length > 0) {
      if (desktopCanResolveDroppedFile()) {
        void admitDroppedLocalFiles(oversized, "oversized");
      } else {
        rejectOversizedFiles(oversized);
      }
    }
  };
  const removeAttachment = (id: string) => {
    if (uploading()) return;
    const next = contextState.attachments.filter((attachment) => attachment.id !== id);
    setAttachments(next);
    pruneBrokenPreviews((brokenId) => brokenId !== id);
    if (next.length < MAX_ATTACHMENTS) setAttachmentNotice(null);
    if (sendFailure() === "file_too_large" && !matchesAttachmentSizeError(props.error, next)) {
      if (props.error) setDismissedError(props.error);
      setSendFailure(null);
    }
  };
  const setMentions = (next: Parameters<typeof setMentionsSignal>[0]) => {
    const value =
      typeof next === "function"
        ? (next as (current: string[]) => string[])(contextState.mentions)
        : next;
    const changed = !sameMentions(contextState.mentions, value);
    contextState.mentions = value;
    setMentionsSignal(value);
    if (changed) publishField("mentions", value);
  };
  const setAllBots = (next: Parameters<typeof setAllBotsSignal>[0]) => {
    const value = typeof next === "function" ? next(contextState.allBots) : next;
    const changed = contextState.allBots !== value;
    contextState.allBots = value;
    setAllBotsSignal(value);
    if (changed) publishField("allBots", value);
  };
  const setReply = (next: Message | null) => {
    const changed = contextState.reply !== next;
    contextState.reply = next;
    setReplySignal(next);
    if (changed) publishField("reply", next);
  };

  function quoteSelection(next: ChatQuote) {
    if (props.group || !props.onQuote) return;
    const current = quote();
    if (current && sameQuote(current, next)) {
      clearQuoteUndo();
      restoreDraftCursor();
      return;
    }
    // The Store publishes the new props after this event. Capture the old
    // value now and compare against this edit's revision on the next press.
    const revision = (props.quoteRevision ?? 0) + 1;
    const previous = current && { ...current };
    props.onQuote(next);
    if (previous) {
      offerQuoteUndo({ previous, next, revision });
    } else {
      clearQuoteUndo();
    }
    restoreDraftCursor();
  }

  function restoreQuote() {
    const undo = quoteUndo();
    if (!undo) return;
    const current = quote();
    if (
      !current ||
      !sameQuote(current, undo.next) ||
      (props.quoteRevision ?? 0) !== undo.revision
    ) {
      clearQuoteUndo();
      return;
    }
    clearQuoteUndo();
    props.onQuote?.(undo.previous);
    restoreDraftCursor();
  }

  function clearQuote() {
    if (!quote()) return;
    clearQuoteUndo();
    props.onQuote?.(null);
    restoreDraftCursor();
  }

  // A replacement Thread view (opened while an older view's send is still in
  // flight) consumes the slot's accepted updates instead of starting from a
  // one-time snapshot.
  createEffect(
    () => keep?.current?.(),
    (slot) => {
      if (!slot || slot.generation === consumedGeneration) return;
      consumedGeneration = slot.generation;
      fieldRevisions = { ...slot.revisions };
      const incomingAttachments = slot.context.attachments ?? [];
      releaseAttachments(
        contextState.attachments.filter(
          (attachment) => !incomingAttachments.some((incoming) => incoming.id === attachment.id),
        ),
      );
      contextState.attachments = [...incomingAttachments];
      pruneBrokenPreviews((id) => incomingAttachments.some((attachment) => attachment.id === id));
      contextState.mentions = [...slot.context.mentions];
      contextState.allBots = slot.context.allBots;
      contextState.reply = slot.context.reply;
      setAttachmentsSignal([...contextState.attachments]);
      setMentionsSignal([...contextState.mentions]);
      setAllBotsSignal(contextState.allBots);
      setReplySignal(contextState.reply);
    },
  );

  // The visit this composer belongs to: one mount, one visit of the Chat. The
  // page keeps a view mounted — hidden — while its apps answer the host's
  // teardown request, so a Chat the reader leaves and returns to reuses this
  // very composer, and each leave starts a new visit.
  const [visit, setVisit] = createSignal(0);

  // The reader left this Chat, and its view stays mounted — hidden — while its
  // apps answer the host's teardown request. A File the composer picked belongs
  // to the visit that just ended, so it goes now rather than when the frame
  // unmounts: a quick return reuses this very composer. The draft is the page's
  // own, and it stays for the Chat.
  createEffect(
    () => props.retiring,
    (leaving) => {
      if (!leaving) return;
      setVisit((count) => count + 1);
      activeUploadAbort?.abort();
      clearUploadUi();
      setAttachments([]);
      setBrokenPreviewIds(new Set<string>());
      setAttachmentNotice(null);
      setAttachmentError(null);
      setDragging(false);
      setDropNotice(null);
      setMentionOpen(false);
      setReply(null);
      clearQuoteUndo();
      setSendFailure(null);
      setDismissedError(null);
      setUnconfirmed(null);
      setSendNote(null);
      sendNoteDraft = null;
    },
  );

  // A failure the Space replaced with another answer (or cleared on the next
  // send) no longer belongs beside the composer.
  createEffect(
    () => {
      const error = props.error;
      const failure = sendFailure();
      return [
        error,
        failure,
        dismissedError(),
        t("error.upload"),
        failure === "file_too_large" && matchesAttachmentSizeError(error, attachments()),
      ] as const;
    },
    ([error, failure, dismissed, uploadError, matchesSizeError]) => {
      if (dismissed !== null && error !== dismissed) {
        setDismissedError(null);
      }
      if (failure === "upload" && error !== uploadError) {
        setSendFailure(null);
      } else if (failure === "send" && error === null) {
        setSendFailure(null);
      } else if (failure === "file_too_large" && !matchesSizeError) {
        setSendFailure(null);
      }
    },
  );

  // An upload failure is only retryable while the Files it was restoring are
  // still in this composer; once the reader clears them, the shared Banner
  // path names the failure instead of a Retry that would send a new draft.
  createEffect(
    () => [attachments().length, sendFailure()] as const,
    ([count, failure]) => {
      if (failure === "upload" && count === 0) setSendFailure(null);
    },
  );

  // A record read that lands after the lost receipt settles it without a
  // second press: the Message is visibly in the Chat, so the notice must not
  // keep saying it may have arrived.
  createEffect(
    () => {
      const pending = unconfirmed();
      if (!pending || pending.checked || pending.delivered) return null;
      return recordedMessage(pending.text, pending.before) ? pending : null;
    },
    (pending) => {
      if (pending) setUnconfirmed({ ...pending, checking: false, checked: true, delivered: true });
    },
  );

  // Keep safe-moment auto-reloads from discarding queued files or an active send.
  onCleanup(registerClientUpdateGuard("draft", () => contextState.attachments.length > 0));
  onCleanup(registerClientUpdateGuard("work", () => sendingInFlightCount > 0));

  // A composer with no Thread slot owns its pending object URLs outright.
  // A Thread's slot outlives the view, so the Chat view releases those when
  // the slot is dropped or the Chat leaves.
  onCleanup(() => {
    if (composer) detachComposer(composer);
    if (typeof document !== "undefined") {
      document.removeEventListener("selectionchange", rememberDraftCursor);
      document.removeEventListener("pointerdown", onDocumentPointerDown, true);
    }
    if (quoteUndoTimer !== undefined) clearTimeout(quoteUndoTimer);
    if (uploadProgressTimer !== undefined) {
      clearTimeout(uploadProgressTimer);
      uploadProgressTimer = undefined;
    }
    if (!keep) {
      activeUploadAbort?.abort();
      activeUploadAbort = null;
      releaseAttachments(contextState.attachments);
    }
  });

  // Close the Group mention listbox on outside press, Escape, or iframe focus.
  createEffect(
    () => mentionOpen(),
    (open) => {
      if (!open) return;
      const onPointerDown = (event: PointerEvent) => {
        if (form !== undefined && !form.contains(event.target as Node)) {
          setMentionOpen(false);
        }
      };
      const onIframeBlur = () => {
        if (document.activeElement?.tagName === "IFRAME") setMentionOpen(false);
      };
      const releaseLayer = openShortcutLayer({
        id: "composer-mention",
        close: () => setMentionOpen(false),
      });
      document.addEventListener("pointerdown", onPointerDown, true);
      window.addEventListener("blur", onIframeBlur);
      return () => {
        releaseLayer();
        document.removeEventListener("pointerdown", onPointerDown, true);
        window.removeEventListener("blur", onIframeBlur);
      };
    },
  );

  const mentionMatches = () => {
    const query = mentionQuery().trim().toLocaleLowerCase();
    return identity
      .groupMembers()
      .filter((member) => member.name.toLocaleLowerCase().includes(query))
      .sort((left, right) => left.name.localeCompare(right.name));
  };

  function edit(value: string) {
    clearSendNote();
    setDropNotice(null);
    props.onEdit(value);
    if (!props.group) return;
    setMentions((current) =>
      current.filter((id) => {
        const member = identity.groupMembers().find((known) => known.id === id);
        return member === undefined || value.includes(`@${member.name}`);
      }),
    );
    if (allBots() && !value.includes("@all")) setAllBots(false);
    const caret = composer?.selectionStart ?? value.length;
    const before = value.slice(0, caret);
    const match = /(?:^|\s)@([^\s@]*)$/.exec(before);
    if (match) {
      setMentionQuery(match[1] ?? "");
      setMentionActive(0);
      setMentionOpen(true);
    } else {
      setMentionOpen(false);
      setMentionQuery("");
    }
  }

  // Fills a Card's prompt action without clobbering an existing unsent draft
  // or tracked Group @mentions, and without spontaneously opening the mention
  // popover when the prompt carries `@`.
  function appendPrompt(text: string) {
    clearSendNote();
    setDropNotice(null);
    setMentionOpen(false);
    setMentionQuery("");
    const current = props.draft;
    const next = current.trim() === "" ? text : `${current.trimEnd()}\n${text}`;
    props.onEdit(next);
    focus();
    queueMicrotask(() => {
      if (!composer) return;
      const end = next.length;
      composer.setSelectionRange(end, end);
    });
  }

  function insertMention(name: string) {
    clearSendNote();
    const token = `@${name} `;
    const caret = composer?.selectionStart ?? props.draft.length;
    const before = props.draft.slice(0, caret);
    const match = /(?:^|\s)@([^\s@]*)$/.exec(before);
    const start = match ? caret - (match[1]?.length ?? 0) - 1 : caret;
    const separator = !match && start > 0 && !/\s$/.test(props.draft.slice(0, start)) ? " " : "";
    const next = `${props.draft.slice(0, start)}${separator}${token}${props.draft.slice(caret)}`;
    props.onEdit(next);
    setMentionOpen(false);
    setMentionQuery("");
    queueMicrotask(() => {
      composer?.focus();
      composer?.setSelectionRange(next.length, next.length);
    });
  }

  // The Bots this draft addresses. A direct Chat addresses its own Bot; a
  // Group addresses every Bot member when `@all` is named or when the draft
  // names no Bot, and otherwise only the mentioned Bots.
  function addressedBots(): Bot[] {
    if (props.group === null || props.group === undefined) {
      return props.bot ? [props.bot] : [];
    }
    const members = identity
      .groupMembers()
      .filter((member) => member.kind === "bot")
      .map((member) => identity.botOf(member.id))
      .filter((bot): bot is Bot => bot !== null);
    const mentioned = mentions()
      .map((id) => identity.botOf(id))
      .filter((bot): bot is Bot => bot !== null);
    if (allBots()) return members;
    return mentioned.length > 0 ? mentioned : members;
  }

  // Whether any addressed Bot works on this machine's own Local Computer: its
  // Home Computer may be this machine, or this machine may hold one of its
  // live Computer Grants. A stale `computer_access` entry is not a grant —
  // grants are revoked from `granted_computers` alone. Only then can a folder
  // path name a place that Bot can reach.
  async function anAddressedBotWorksHere(): Promise<boolean> {
    const localId = await localComputerId();
    if (!localId) return false;
    return addressedBots().some(
      (bot) => bot.computer === localId || (bot.granted_computers ?? []).includes(localId),
    );
  }

  // Synchronous drag-hover check: only show the Shift+Drop local-path hint in
  // the desktop shell when an addressed Bot actually runs on this computer.
  function desktopDragFileHint(): boolean {
    const localId = props.localComputerId;
    if (!localId || !desktopCanResolveDroppedFile()) return false;
    return addressedBots().some(
      (bot) => bot.computer === localId || (bot.granted_computers ?? []).includes(localId),
    );
  }

  // A folder lands as a path at the caret, or as one calm line: only the
  // shell can turn a dropped folder into a path, and only a Bot on this
  // machine can use one. Every other case says what works instead, and no
  // folder ever becomes a broken attachment.
  async function admitDroppedFolder(folder: File) {
    const activeVisit = visit();
    if (!desktopCanResolveDroppedFolder()) {
      setDropNotice(t("chatActions.composer.dropFolderHint"));
      return;
    }
    const worksHere = await anAddressedBotWorksHere();
    if (visit() !== activeVisit) return;
    if (!worksHere) {
      setDropNotice(t("chat.composer.dropFolderUnavailable"));
      return;
    }
    const path = await resolveDroppedFolderPath(folder);
    if (visit() !== activeVisit) return;
    if (path === null) setDropNotice(t("chatActions.composer.dropFolderHint"));
    else insertLocalPaths([path]);
  }

  // References regular local files by path in the desktop app when the User
  // holds Shift (explicit path reference) or selects/drops/pastes a file larger
  // than the Space upload cap onto a Bot running on this computer.
  async function admitDroppedLocalFiles(files: File[], reason: "oversized" | "explicit") {
    const activeVisit = visit();
    if (!desktopCanResolveDroppedFile()) {
      if (reason === "explicit") setDropNotice(t("chatActions.composer.dropFileHint"));
      else rejectOversizedFiles(files);
      return;
    }
    const worksHere = await anAddressedBotWorksHere();
    if (visit() !== activeVisit) return;
    if (!worksHere) {
      if (reason === "explicit") setDropNotice(t("chat.composer.dropFileUnavailable"));
      else rejectOversizedFiles(files);
      return;
    }
    const resolvedPaths: string[] = [];
    const resolvedFiles: File[] = [];
    const fallbackFiles: File[] = [];
    for (const file of files) {
      const path = await resolveDroppedFilePath(file);
      if (visit() !== activeVisit) return;
      if (path !== null) {
        resolvedPaths.push(path);
        resolvedFiles.push(file);
      } else {
        fallbackFiles.push(file);
      }
    }
    if (resolvedPaths.length > 0) {
      insertLocalPaths(resolvedPaths);
      if (reason === "oversized") {
        setDropNotice(
          resolvedFiles.length === 1
            ? t("chat.composer.dropFileOversizedReferenced", {
                name: resolvedFiles[0]?.name ?? "",
                limit: MAX_FILE_LABEL,
              })
            : t("chat.composer.dropFilesOversizedReferenced", {
                count: resolvedFiles.length,
                limit: MAX_FILE_LABEL,
              }),
        );
      } else {
        setDropNotice(t("chat.composer.dropFileReferenced"));
      }
    }
    if (fallbackFiles.length > 0) {
      if (reason === "explicit") {
        setDropNotice(t("chatActions.composer.dropFileHint"));
      } else {
        rejectOversizedFiles(fallbackFiles);
      }
    }
  }

  // Quoted local path references replace the selection — backticks keep a path
  // with spaces a single thing — and the caret ends up after them. Surrounding
  // text keeps one separating space without doubling it. A path that already
  // carries a backtick stays bare: quoting it would misread where it ends.
  function insertLocalPaths(paths: readonly string[]) {
    clearSendNote();
    const formatted = paths.map((path) => (path.includes("`") ? path : `\`${path}\``)).join(" ");
    const start = composer?.selectionStart ?? props.draft.length;
    const end = Math.max(start, composer?.selectionEnd ?? start);
    const before = props.draft.slice(0, start);
    const after = props.draft.slice(end);
    const lead = before === "" || /\s$/.test(before) ? "" : " ";
    const trail = after === "" || !/^\s/.test(after) ? " " : "";
    const inserted = `${lead}${formatted}${trail}`;
    props.onEdit(`${before}${inserted}${after}`);
    queueMicrotask(() => {
      composer?.focus();
      const settled = before.length + inserted.length;
      composer?.setSelectionRange(settled, settled);
    });
  }

  function chooseMention(member: { kind: "user" | "bot"; id: string; name: string }) {
    setMentions((current) => (current.includes(member.id) ? current : [...current, member.id]));
    insertMention(member.name);
  }

  function chooseAllBots() {
    setAllBots(true);
    insertMention("all");
  }

  function chooseActiveMention() {
    const members = mentionMatches();
    if (mentionActive() < members.length) {
      const member = members[mentionActive()];
      if (member) chooseMention(member);
    } else {
      chooseAllBots();
    }
  }

  function replyTo(message: Message) {
    setReply(message);
    queueMicrotask(() => composer?.focus());
  }

  function focus(atEnd = false) {
    if (!composer?.isConnected) return;
    composer.focus();
    if (atEnd) {
      const end = composer.value.length;
      composer.setSelectionRange(end, end);
    }
  }

  function attach() {
    if (uploading()) return;
    picker?.click();
  }

  // A draft is not empty just because it cannot be sent yet.
  const hasDraft = () => props.draft.trim() !== "" || attachments().length > 0;
  const hasContent = () =>
    !uploading() && !props.submitting && (!!props.bot || !!props.group) && hasDraft();
  const choosingModel = () => modelChoice?.needs() === true;
  // The send gate still refuses a Bot that cannot run, including one whose
  // Model list has not loaded; only the press is redirected to the chooser.
  const canSend = () => !blocked() && hasContent();
  const canSubmit = () => canSend() || (choosingModel() && hasContent());
  // Attachments are local draft edits: they stay available while the Model
  // list loads or a Model choice is pending, and are refused only when the
  // composer itself is locked for a Bot with no usable Model.
  const canEditAttachments = () => (editsAllowed ? editsAllowed() : !blocked()) || choosingModel();

  async function send(event?: SubmitEvent) {
    event?.preventDefault();
    if (choosingModel()) {
      // An empty draft has nothing to send and no reason to open the chooser.
      if (hasContent()) modelChoice?.open();
      return;
    }
    const text = props.draft;
    const sentAttachments = [...attachments()];
    const sentMentions = [...contextState.mentions];
    const sentAllBots = contextState.allBots;
    const sentReply = contextState.reply;
    const sentQuote = quote();
    const sentQuoteRevision = props.quoteRevision ?? 0;
    const sentConversationId = props.conversationId;
    const sentText = sentQuote ? withChatQuote(sentQuote, text.trim()) : text.trim();
    // The visit and the edit count this send belongs to. A File belongs to the
    // visit that picked it, and text the User has written since moved the draft
    // on, so neither is put back over what the composer holds now.
    const started = visit();
    const edits = props.edits;
    if (!canSend() || uploading()) return;
    if (props.sendBlockedOffline?.() === true) {
      sendNoteDraft = props.draft;
      setSendNote("offline");
      return;
    }
    setSendNote(null);
    sendNoteDraft = null;
    const before = new Set((props.messages ?? []).map((message) => message.id));
    setSendFailure(null);
    setAttachmentError(null);
    setUnconfirmed(null);
    setDropNotice(null);
    clearQuoteUndo();
    // The reader joins the conversation at the foot again.
    onJoinFoot();
    props.onDraft("");
    setAttachmentNotice(null);
    // Hold the object URLs through the send outcome: a refusal may restore
    // these exact attachments, while a delivery releases them below. The
    // uploading snapshot keeps the rail on screen until the outcome settles.
    setAttachments([], { revoke: false });
    const hasFiles = sentAttachments.length > 0;
    const sendToken = ++sendSerial;
    const route: MessageRoute | undefined = props.group
      ? {
          mentions: sentMentions,
          allBots: sentAllBots,
          replyTo: sentReply?.id ?? null,
          ...(sentReply ? { thread: sentReply.thread_id ?? sentReply.id } : {}),
        }
      : sentQuote
        ? { replyTo: sentQuote.messageId }
        : undefined;
    // The recorded Sending preference decides how a Message behaves while the
    // Run works; the composer names no per-Message mode.
    const uploadAbort = hasFiles ? new AbortController() : null;
    const parentSignal = uploadAbort ? keep?.signal?.() : undefined;
    const onGroupAbort = () => uploadAbort?.abort();
    if (uploadAbort && parentSignal) {
      if (parentSignal.aborted) {
        uploadAbort.abort();
      } else {
        parentSignal.addEventListener("abort", onGroupAbort, { once: true });
      }
    }
    let latestProgress: UploadProgress | null = hasFiles
      ? {
          index: 1,
          total: sentAttachments.length,
          name: sentAttachments[0]?.file.name ?? "",
          percent: 0,
        }
      : null;
    let revealProgress = false;
    if (hasFiles) {
      if (uploadProgressTimer !== undefined) {
        clearTimeout(uploadProgressTimer);
        uploadProgressTimer = undefined;
      }
      activeUploadAbort = uploadAbort;
      setUploading(true);
      setUploadingAttachments(sentAttachments);
      setUploadProgress(null);
      uploadProgressTimer = setTimeout(() => {
        if (activeUploadAbort !== uploadAbort) return;
        uploadProgressTimer = undefined;
        revealProgress = true;
        if (latestProgress !== null) setUploadProgress(latestProgress);
      }, UPLOAD_PROGRESS_DELAY_MS);
    }
    sendingInFlightCount += 1;
    let outcome: Awaited<ReturnType<ComposerProps["onSend"]>>;
    try {
      const files = sentAttachments.map((attachment) => attachment.file);
      outcome = uploadAbort
        ? await sendMessage(sentText, files, route, undefined, undefined, {
            signal: uploadAbort.signal,
            onUploadProgress: (progress) => {
              if (activeUploadAbort !== uploadAbort) return;
              latestProgress = progress;
              if (progress === null) {
                if (uploadProgressTimer !== undefined) {
                  clearTimeout(uploadProgressTimer);
                  uploadProgressTimer = undefined;
                }
                setUploadProgress(null);
              } else if (revealProgress) {
                setUploadProgress(progress);
              }
            },
          })
        : await sendMessage(sentText, files, route);
    } finally {
      parentSignal?.removeEventListener("abort", onGroupAbort);
      sendingInFlightCount -= 1;
    }
    // Nothing left the composer, so it takes its text back: the text it was
    // given, and only while the User has written nothing since. The File
    // belongs to that same draft, so it returns while no newer File replaced
    // it; a newer reply target does not take the failed File away. A late
    // outcome from an older send never touches a newer draft.
    const latestSend = sendToken === sendSerial;
    const aborted = uploadAbort?.signal.aborted === true;
    let restoredAttachments = false;
    if (outcome === "failed") {
      if (latestSend && props.edits === edits) {
        props.onDraft(text);
        if (
          sentAttachments.length > 0 &&
          visit() === started &&
          contextState.attachments.length === 0
        ) {
          restoredAttachments = setAttachments(sentAttachments, { revoke: false });
        }
      }
      if (!restoredAttachments) releaseAttachments(sentAttachments);
      if (latestSend && !aborted && props.edits === edits) {
        if (restoredAttachments && matchesAttachmentSizeError(props.error, sentAttachments)) {
          setDismissedError(null);
          setSendFailure("file_too_large");
        } else if (!props.group) {
          setSendFailure(props.error === t("error.upload") ? "upload" : "send");
        }
      }
      if (hasFiles && latestSend) clearUploadUiFor(uploadAbort);
      else if (hasFiles && activeUploadAbort === uploadAbort) clearUploadUiFor(uploadAbort);
    } else {
      if (hasFiles && latestSend) clearUploadUiFor(uploadAbort);
      if (latestSend) {
        if (outcome === "unknown" && !props.group) {
          const delivered = recordedMessage(sentText, before);
          setUnconfirmed({
            text: sentText,
            checking: false,
            checked: delivered,
            delivered,
            before,
          });
        }
        pruneBrokenPreviews((id) =>
          contextState.attachments.some((attachment) => attachment.id === id),
        );
        // Mentions belong to the draft: clear them only while the composer holds
        // the Message this send took, never a new draft that still routes to
        // the same Bot or all Bots. A reply is independent, so clear it only if
        // it is still the one this send carried.
        if (props.edits === edits) {
          setMentions([]);
          setAllBots(false);
          setMentionOpen(false);
        }
        if (contextState.reply === sentReply) setReply(null);
        const currentQuote = quote();
        if (
          sentQuote &&
          currentQuote &&
          props.conversationId === sentConversationId &&
          sameQuote(currentQuote, sentQuote) &&
          (props.quoteRevision ?? 0) === sentQuoteRevision
        ) {
          clearQuoteUndo();
          props.onQuote?.(null);
        }
      }
      releaseAttachments(sentAttachments);
    }
    if (composer && latestSend) composer.focus();
  }

  // Asks the record again through the view's real refresh and reports what it
  // found. A Message already in the record confirms delivery; otherwise the
  // notice stays and the reader may check once more.
  async function checkDelivery() {
    const pending = unconfirmed();
    if (!pending || pending.checking) return;
    setUnconfirmed({ ...pending, checking: true });
    try {
      await props.onRefreshConversation?.();
    } catch {
      // The read did not answer; the record still stands as it stands.
    }
    const latest = unconfirmed();
    if (!latest || latest.before !== pending.before) return;
    const delivered = !props.group && recordedMessage(pending.text, pending.before);
    setUnconfirmed({ ...latest, checking: false, checked: true, delivered });
  }

  function onKeyDown(event: KeyboardEvent) {
    if (event.isComposing || event.keyCode === 229) return;
    if (mentionOpen() && (event.key === "ArrowDown" || event.key === "ArrowUp")) {
      event.preventDefault();
      const total = mentionMatches().length + 1;
      setMentionActive((current) =>
        event.key === "ArrowDown" ? (current + 1) % total : (current - 1 + total) % total,
      );
      return;
    }
    if (mentionOpen() && event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      chooseActiveMention();
      return;
    }
    if (event.key === "Escape" && !event.defaultPrevented && mentionOpen()) {
      event.preventDefault();
      setMentionOpen(false);
      return;
    }
    if (event.key === "Enter" && !event.shiftKey) {
      event.preventDefault();
      void send();
    }
  }

  function pick(event: Event) {
    if (uploading()) return;
    setDropNotice(null);
    const input = event.currentTarget as HTMLInputElement;
    admitFiles(Array.from(input.files ?? []));
    // Clearing lets the same file be picked again after it is removed.
    input.value = "";
  }

  function onPaste(event: ClipboardEvent) {
    if (uploading() || !canEditAttachments() || (!props.bot && !props.group) || props.submitting) {
      return;
    }
    setDropNotice(null);
    const pasted = Array.from(event.clipboardData?.files ?? []);
    if (pasted.length === 0) return;
    event.preventDefault();
    admitFiles(pasted);
  }

  function onDragOver(event: DragEvent) {
    if (uploading() || !canEditAttachments() || (!props.bot && !props.group) || props.submitting) {
      return;
    }
    if (!event.dataTransfer?.types.includes("Files")) return;
    event.preventDefault();
    setDragging(true);
  }

  function onDragLeave(event: DragEvent) {
    if (
      form !== undefined &&
      event.relatedTarget instanceof Node &&
      form.contains(event.relatedTarget)
    ) {
      return;
    }
    setDragging(false);
  }

  function onDrop(event: DragEvent) {
    setDragging(false);
    setDropNotice(null);
    if (uploading() || !canEditAttachments() || (!props.bot && !props.group) || props.submitting) {
      return;
    }
    const folder = droppedFolder(event);
    if (folder !== null) {
      // A folder is never an attachment, whatever the shell answers later.
      event.preventDefault();
      void admitDroppedFolder(folder);
      return;
    }
    const dropped = Array.from(event.dataTransfer?.files ?? []);
    if (dropped.length === 0) return;
    event.preventDefault();
    if (event.shiftKey) {
      void admitDroppedLocalFiles(dropped, "explicit");
      return;
    }
    admitFiles(dropped);
  }

  // The field's hint is visually hidden, so the field names it: a stable id per
  // mounted ChatView keeps the two tied together across a read.
  const hintId = createUniqueId();
  const mentionId = createUniqueId();
  const [mentionActive, setMentionActive] = createSignal(0);
  const activeMentionOptionId = () => {
    if (!mentionOpen()) return undefined;
    const index = mentionActive();
    return index < mentionMatches().length ? `${mentionId}-${index}` : `${mentionId}-all`;
  };

  return {
    mounted,
    attachments,
    attachmentNotice,
    attachmentError,
    dismissAttachmentError,
    dismissSendFailure,
    dismissedError,
    uploading,
    uploadingAttachments,
    uploadProgress,
    cancelUpload,
    brokenPreviewIds,
    markBrokenPreview,
    setAttachments,
    removeAttachment,
    dragging,
    desktopDragFileHint,
    dropNotice,
    mentionOpen,
    setMentionOpen,
    mentionQuery,
    setMentionQuery,
    mentions,
    allBots,
    reply,
    setReply,
    quote,
    quoteUndo,
    quoteSelection,
    restoreQuote,
    clearQuote,
    setForm,
    setComposer,
    inputElement: () => composer,
    setPicker,
    mentionMatches,
    edit,
    appendPrompt,
    chooseMention,
    chooseAllBots,
    focus,
    attach,
    replyTo,
    hasDraft,
    canSend,
    canSubmit,
    send,
    sendNote,
    sendFailure,
    unconfirmed,
    checkDelivery,
    onKeyDown,
    pick,
    onPaste,
    onDragOver,
    onDragLeave,
    onDrop,
    hintId,
    mentionId,
    mentionActive,
    setMentionActive,
    activeMentionOptionId,
  };
}

export type ComposerController = ReturnType<typeof createComposer>;
