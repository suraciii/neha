import type { Accessor, Setter } from "solid-js";
import { createEffect, createMemo, createSignal, createUniqueId, For, Show } from "solid-js";
import {
  FileCard,
  FileLightbox,
  type FileLightboxImage,
  fileDownloadUrl,
  fileThumbUrl,
} from "@/entities/file";
import type { FileSummary } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  createFoldController,
  type FoldController,
  type MessageDocumentGroup,
  sharedTitle,
} from "@/shared/lib/chat";
import { type AudioPlaybackController, useReducedMotion } from "@/shared/lib/interaction";
import Icon from "@/shared/ui/Icon";
import AudioPlayer from "./AudioPlayer";
import {
  documentRowTitle,
  type FileEntry,
  imageGroupKey,
  messageFileKind,
  segmentEntries,
} from "./fileGroups";
import "./MessageFiles.css";

interface MessageFilesProps {
  ids: string[];
  files: Record<string, FileSummary>;
  // The single-Chat document-list grouping. Image groups follow the same
  // unified rules in every surface (see the component comment below).
  enhanced?: boolean;
  // Message and Conversation identity: keeps group open/closed state stable by
  // identity rather than by position or count.
  messageId?: string;
  chatId?: string;
  // The single-Chat timeline's fold store, shared across a cross-Message group.
  fold?: FoldController;
  // The document groups the timeline assigned to this Message; a cross-Message
  // group carries parts from every Message it spans.
  documentGroups?: MessageDocumentGroup[];
  // The single Chat's playback registry: its inline audio players register
  // there so the Chat header can pause a player that left the stream's view.
  playback?: AudioPlaybackController;
}

type ImageBlockModel = {
  kind: "images";
  key: string;
  entries: Accessor<FileEntry[]>;
  setEntries: Setter<FileEntry[]>;
};

type DocumentBlockModel = {
  kind: "documents";
  key: string;
  group: Accessor<MessageDocumentGroup>;
  setGroup: Setter<MessageDocumentGroup>;
};

type DocumentRowModel = {
  // Original Message + File identity; the same File can appear in two Messages.
  key: string;
  fileId: string;
  sourceMessageId: string;
  file: FileSummary | null;
};

type SingleBlockModel = {
  kind: "single";
  key: string;
  entry: Accessor<FileEntry>;
  setEntry: Setter<FileEntry>;
};

type FileBlock = ImageBlockModel | DocumentBlockModel | SingleBlockModel;

type ImageShape = "unknown" | "normal" | "tall" | "wide";
type FoldTier = 3 | 4 | 5;

function imageGroupLayout(count: number): "single" | "two" | "three" {
  if (count <= 1) return "single";
  return count <= 4 ? "two" : "three";
}

function foldTier(count: number): FoldTier {
  return Math.min(Math.max(count, 3), 5) as FoldTier;
}

// Paint order for the v4 micro-fan: rear exposures first, outer to inner,
// then the upright 0° cover last so DOM order keeps it on top without a
// stacking tier. Angles are listed by source-image order in the visual spec.
function foldAngles(tier: FoldTier): number[] {
  if (tier === 3) return [0, -6, 6];
  if (tier === 4) return [0, -3.5, 7, -7];
  return [0, -4, 4, -8, 8];
}

function sameEntryList(left: readonly FileEntry[], right: readonly FileEntry[]): boolean {
  return left.length === right.length && left.every((entry, index) => entry === right[index]);
}

function sameIdList(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((id, index) => id === right[index]);
}

function imageSrc(id: string, retrySeed = 0): string {
  const base = fileThumbUrl(id, "md");
  return retrySeed > 0 ? `${base}&retry=${retrySeed}` : base;
}

function localDocumentGroup(
  entries: readonly FileEntry[],
  messageId: string,
  chatId: string,
): MessageDocumentGroup {
  const fileIds = entries.map((entry) => entry.id);
  const total = fileIds.length;
  const foldable = total >= 4;
  return {
    key: `doc:${chatId}:${messageId}:${fileIds[0] ?? ""}`,
    chatId,
    firstMessageId: messageId,
    total,
    foldable,
    topic: foldable ? sharedTitle(entries.map((entry) => entry.file?.name ?? "")) : "",
    fileIds,
    parts: [{ messageId, fileIds, startIndex: 0 }],
  };
}

function scrollContainerOf(element: HTMLElement): HTMLElement | null {
  let parent = element.parentElement;
  while (parent) {
    const overflowY = getComputedStyle(parent).overflowY;
    if (overflowY === "auto" || overflowY === "scroll") return parent;
    parent = parent.parentElement;
  }
  return null;
}

function ImageGroup(props: {
  block: ImageBlockModel;
  fold: FoldController;
  chatId: string;
  messageId: string;
  pointerReturnId: () => string | null;
  failed: () => Readonly<Record<string, boolean>>;
  retrySeeds: () => Readonly<Record<string, number>>;
  imageShape: (id: string) => ImageShape;
  onTriggerBlur: (id: string) => void;
  onTriggerKey: (id: string) => void;
  onOpen: (event: MouseEvent, id: string) => void;
  onImageError: (id: string) => void;
  onImageLoad: (id: string, image: HTMLImageElement) => void;
  onRetry: (id: string) => void;
  registerTrigger: (id: string, element: HTMLButtonElement) => void;
  registerRow: (id: string, element: HTMLElement) => void;
}) {
  const entries = () => props.block.entries();
  const count = () => entries().length;
  const layout = () => imageGroupLayout(count());
  const foldKey = () => imageGroupKey(props.chatId, props.messageId, entries()[0]?.id ?? "");
  const foldable = () => count() >= 3;
  const open = () => props.fold.isOpen(foldKey(), foldable());
  const printsId = createUniqueId();
  const reduced = useReducedMotion();
  let foldEl: HTMLDivElement | undefined;
  let toggleButton: HTMLButtonElement | undefined;
  const displayName = (entry: FileEntry) => entry.file?.name ?? t("chat.files.unknown");
  const firstEntry = () => entries()[0]!;
  const failed = (id: string) => props.failed()[id] === true;
  const retrySeed = (id: string) => props.retrySeeds()[id] ?? 0;
  const shape = () => (layout() === "single" ? props.imageShape(firstEntry().id) : "normal");

  const foldLeaves = createMemo(() => {
    const list = entries();
    if (list.length < 3) return [];
    const tier = foldTier(list.length);
    return foldAngles(tier)
      .map((angle, index) => ({
        entry: list[index]!,
        angle,
        layer: tier - index,
        cover: index === 0,
      }))
      .sort((left, right) => left.layer - right.layer);
  });

  function toggleGroup() {
    const nextOpen = !open();
    const before = foldEl?.getBoundingClientRect().height ?? 0;
    props.fold.toggle(foldKey(), true);
    if (toggleButton?.isConnected && document.activeElement !== toggleButton) {
      toggleButton.focus({ preventScroll: true });
    }
    if (reduced() || typeof foldEl?.animate !== "function" || before <= 0) return;
    queueMicrotask(() => {
      if (!foldEl?.isConnected) return;
      const after = foldEl.getBoundingClientRect().height;
      if (Math.abs(after - before) < 0.5) return;
      foldEl.animate(
        [
          { height: `${before}px`, overflow: "clip" },
          { height: `${after}px`, overflow: "clip" },
        ],
        { duration: 200, easing: "cubic-bezier(0.2, 0.7, 0.3, 1)" },
      );
      const face = foldEl.querySelector<HTMLElement>(
        nextOpen ? ".message-images__prints" : ".message-images__stack",
      );
      face?.animate(
        [
          { opacity: 0.68, transform: "scale(0.96)" },
          { opacity: 1, transform: "none" },
        ],
        { duration: 180, easing: "cubic-bezier(0.2, 0.7, 0.3, 1)" },
      );
    });
  }

  const failureBox = (entry: FileEntry) => (
    <span class="message-images__failure" role="status" data-image-failure="">
      <Icon name="image" size="sm" class="message-images__failure-icon" />
      <span class="message-images__failure-text" data-image-failure-text="">
        {t("chat.images.failed")}
      </span>
      <span class="message-images__failure-actions">
        <button
          type="button"
          class="message-images__retry"
          data-image-retry=""
          onClick={() => props.onRetry(entry.id)}
        >
          {t("chat.file.retry")}
        </button>
        <a
          class="message-images__download"
          data-image-download=""
          href={fileDownloadUrl(entry.id)}
          download={displayName(entry)}
          aria-label={t("chat.file.download", { name: displayName(entry) })}
        >
          <Icon name="download" size="sm" />
        </a>
      </span>
    </span>
  );

  return (
    <div
      class="message-images"
      data-enhanced="true"
      data-layout={layout()}
      data-open={open() ? "true" : "false"}
      data-fold-key={foldKey()}
      data-foldable={foldable() ? "true" : "false"}
      data-fold-tier={foldable() ? String(foldTier(count())) : undefined}
      data-image-shape={layout() === "single" ? shape() : undefined}
    >
      <div class="message-images__fold" ref={foldEl} data-image-fold="">
        <Show when={foldable()}>
          <button
            class="message-images__stack"
            type="button"
            data-image-stack=""
            aria-label={t("chat.file.viewIndexed", {
              index: 1,
              count: count(),
              name: displayName(firstEntry()),
            })}
            data-pointer-return={props.pointerReturnId() === firstEntry().id ? "true" : undefined}
            onBlur={() => props.onTriggerBlur(firstEntry().id)}
            onKeyDown={() => props.onTriggerKey(firstEntry().id)}
            onClick={(event) => props.onOpen(event, firstEntry().id)}
          >
            <For each={foldLeaves()}>
              {(leaf) => (
                <span
                  class={`message-images__stack-leaf${
                    leaf.cover ? " message-images__stack-leaf--cover" : ""
                  }`}
                  data-image-leaf=""
                  data-cover={leaf.cover ? "true" : undefined}
                  style={{ "--fold-tilt": `${leaf.angle}deg` }}
                >
                  <Show
                    when={!failed(leaf.entry.id)}
                    fallback={
                      <span
                        class="message-images__stack-placeholder"
                        aria-hidden="true"
                        data-image-placeholder=""
                      >
                        <Icon name="image" size="sm" />
                      </span>
                    }
                  >
                    <img
                      class="message-images__stack-img"
                      data-image-thumb=""
                      src={imageSrc(leaf.entry.id, retrySeed(leaf.entry.id))}
                      alt=""
                      aria-hidden="true"
                      loading="lazy"
                      decoding="async"
                      onLoad={(event) => props.onImageLoad(leaf.entry.id, event.currentTarget)}
                      onError={() => props.onImageError(leaf.entry.id)}
                    />
                  </Show>
                  <Show when={leaf.cover}>
                    <span class="message-images__stack-count" data-image-count="">
                      {t("chat.images.stackCount", { count: count() })}
                    </span>
                  </Show>
                </span>
              )}
            </For>
          </button>
        </Show>
        <div class="message-images__prints" id={printsId} data-image-grid="">
          <For each={entries()}>
            {(entry, index) => (
              <Show when={count() <= 9 || index() < 9}>
                <Show
                  when={!failed(entry.id)}
                  fallback={
                    <div
                      class="message-image message-image--failed"
                      data-image-failed="true"
                      data-file={entry.id}
                      data-source-message={props.messageId}
                      ref={(element) => {
                        props.registerRow(entry.id, element);
                      }}
                    >
                      {failureBox(entry)}
                    </div>
                  }
                >
                  <button
                    class="message-image"
                    type="button"
                    data-file={entry.id}
                    data-source-message={props.messageId}
                    ref={(element) => {
                      props.registerTrigger(entry.id, element);
                      props.registerRow(entry.id, element);
                    }}
                    aria-label={
                      count() === 1
                        ? t("chat.file.view", { name: displayName(entry) })
                        : t("chat.file.viewIndexed", {
                            name: displayName(entry),
                            index: index() + 1,
                            count: count(),
                          })
                    }
                    data-pointer-return={props.pointerReturnId() === entry.id ? "true" : undefined}
                    onBlur={() => props.onTriggerBlur(entry.id)}
                    onKeyDown={() => props.onTriggerKey(entry.id)}
                    onClick={(event) => props.onOpen(event, entry.id)}
                  >
                    <img
                      class="message-image__img"
                      data-image-thumb=""
                      src={imageSrc(entry.id, retrySeed(entry.id))}
                      alt={displayName(entry)}
                      loading="lazy"
                      decoding="async"
                      onLoad={(event) => props.onImageLoad(entry.id, event.currentTarget)}
                      onError={() => props.onImageError(entry.id)}
                    />
                    <Show when={count() > 9 && index() === 8}>
                      <span class="message-images__more" aria-hidden="true" data-image-more="">
                        {`+${count() - 9}`}
                      </span>
                    </Show>
                    <Show when={layout() === "single" && shape() === "tall"}>
                      <span class="message-images__long-badge" data-image-long-badge="">
                        {t("chat.images.longBadge")}
                      </span>
                    </Show>
                  </button>
                </Show>
              </Show>
            )}
          </For>
        </div>
        <Show when={foldable()}>
          <button
            ref={(element) => {
              toggleButton = element;
            }}
            class="message-images__toggle"
            type="button"
            data-image-toggle=""
            aria-expanded={open() ? "true" : "false"}
            aria-controls={printsId}
            onClick={toggleGroup}
          >
            <Show
              when={open()}
              fallback={
                <>
                  <Icon name="layers" size="sm" />
                  <span>{t("chat.images.expandAll", { count: count() })}</span>
                </>
              }
            >
              <Icon name="collapse" size="sm" />
              <span>{t("chat.images.collapse")}</span>
            </Show>
          </button>
        </Show>
      </div>
    </div>
  );
}

// One continuous paper sheet for a document group. The first Message of a
// cross-Message group renders every row of the group here, in original
// Message then File order, and each row names its source Message; the later
// Messages keep their own article but render no duplicate sheet.
function DocumentSheet(props: {
  block: DocumentBlockModel;
  fold: FoldController;
  files: Accessor<Record<string, FileSummary>>;
}) {
  const group = () => props.block.group();
  const [activeKey, setActiveKey] = createSignal<string | null>(null);
  let rowCache = new Map<string, DocumentRowModel>();

  const rows = createMemo<DocumentRowModel[]>(() => {
    const current = group();
    const files = props.files();
    const nextCache = new Map<string, DocumentRowModel>();
    const list: DocumentRowModel[] = [];
    for (const part of current.parts) {
      for (const fileId of part.fileIds) {
        const key = `${part.messageId}\u0000${fileId}`;
        const file = files[fileId] ?? null;
        const previous = rowCache.get(key);
        const row =
          previous && previous.file === file
            ? previous
            : { key, fileId, sourceMessageId: part.messageId, file };
        nextCache.set(key, row);
        list.push(row);
      }
    }
    rowCache = nextCache;
    return list;
  });

  const activeIndex = () => {
    const active = activeKey();
    if (active === null) return -1;
    return rows().findIndex((row) => row.key === active);
  };
  const activeWouldHide = () => {
    const current = group();
    if (!current.foldable) return false;
    return activeIndex() >= 2;
  };
  const open = () => {
    const current = group();
    if (!current.foldable) return true;
    return props.fold.isOpen(current.key, true) || activeWouldHide();
  };
  // A fourth File arriving must not hide the row the reader is operating:
  // opening automatically keeps the focused row visible, with the automatic
  // marker a manual toggle clears.
  createEffect(
    () => {
      const current = group();
      if (!current.foldable || !activeWouldHide()) return null;
      return props.fold.isOpen(current.key, true) ? null : current.key;
    },
    (key) => {
      if (key === null) return;
      // The effect callback must not read reactive state directly; the
      // automatic open is recorded after the current render flush.
      queueMicrotask(() => {
        if (!props.fold.isOpen(key, true)) props.fold.autoExpand(key, true);
      });
    },
  );
  const showHeader = () => group().foldable;
  function toggleGroup(event: MouseEvent) {
    const head = event.currentTarget as HTMLElement;
    const current = group();
    const scroller = scrollContainerOf(head);
    const before = head.getBoundingClientRect().top;
    props.fold.toggle(current.key, current.foldable);
    if (scroller) {
      queueMicrotask(() => {
        if (!head.isConnected) return;
        const delta = head.getBoundingClientRect().top - before;
        if (Math.abs(delta) > 0.5) scroller.scrollTop += delta;
      });
    }
  }

  return (
    <div
      class="message-docs"
      data-doc-group={group().key}
      data-foldable={group().foldable ? "true" : "false"}
      onFocusIn={(event) => {
        // Only a focus that actually lands inside this sheet is this group's;
        // a preview dialog renders through a portal and keeps the row active.
        if (!(event.target instanceof Node) || !event.currentTarget.contains(event.target)) {
          return;
        }
        const row =
          event.target instanceof Element ? event.target.closest<HTMLElement>("[data-file]") : null;
        if (row) {
          setActiveKey(`${row.dataset.sourceMessage ?? ""}\u0000${row.dataset.file ?? ""}`);
        } else {
          setActiveKey(null);
        }
      }}
      onFocusOut={(event) => {
        if (!(event.target instanceof Node) || !event.currentTarget.contains(event.target)) {
          return;
        }
        const related = event.relatedTarget instanceof Element ? event.relatedTarget : null;
        if (related && related.closest("[data-file]") && event.currentTarget.contains(related)) {
          return;
        }
        // A preview dialog opened from a row keeps that row active while the
        // reader works in it.
        if (related && related.closest('[role="dialog"]')) return;
        // Some engines report no relatedTarget while the preview's initial
        // focus lands in its dialog, so check where focus settled before
        // letting go of the row.
        const leaving = activeKey();
        queueMicrotask(() => {
          if (activeKey() !== leaving) return;
          const active = document.activeElement;
          if (
            active instanceof Element &&
            (active.closest('[role="dialog"]') || active.closest("[data-file]"))
          ) {
            return;
          }
          // A preview dialog mounts and takes focus around this turn; the row
          // it was opened from stays active for the life of the dialog.
          if (document.querySelector('[role="dialog"]')) return;
          setActiveKey(null);
        });
      }}
    >
      <Show when={showHeader()}>
        <button
          class="message-docs__head"
          type="button"
          aria-expanded={open() ? "true" : "false"}
          onClick={toggleGroup}
        >
          <Icon name="folder" size="sm" class="message-docs__folder" />
          <span class="message-docs__title">{group().topic || t("chat.files.group")}</span>
          <span class="message-docs__action">
            <span>
              {open()
                ? t("chat.files.collapse")
                : t("chat.files.revealAll", { count: group().total })}
            </span>
            <Icon name="chevron-down" size="sm" class="message-docs__chev" />
          </span>
        </button>
      </Show>
      <For each={rows()}>
        {(row, index) => (
          <div
            class="message-docs__row"
            data-file={row.fileId}
            data-source-message={row.sourceMessageId}
            hidden={group().foldable && !open() && index() >= 2}
          >
            <FileCard
              id={row.fileId}
              file={row.file}
              variant="document-row"
              shortName={
                group().topic !== ""
                  ? documentRowTitle(row.file?.name ?? "", group().topic)
                  : undefined
              }
            />
          </div>
        )}
      </For>
    </div>
  );
}

// A Message's Files in their recorded order. Image groups follow the same
// rules in every surface (one-to-one, Group, Thread, and TaskThread): one
// natural image, two in a square grid, three to ten in the unified grid that
// folds into the v4 micro-fan under a narrow image container. `enhanced`
// keeps its original document-list role for the single Chat only; audio,
// PDFs, and other Files keep their existing presentations.
export default function MessageFiles(props: MessageFilesProps) {
  const [failedImages, setFailedImages] = createSignal<Record<string, boolean>>({});
  const [retrySeeds, setRetrySeeds] = createSignal<Record<string, number>>({});
  const [imageSizes, setImageSizes] = createSignal<
    Record<string, { width: number; height: number }>
  >({});
  const [pointerReturnId, setPointerReturnId] = createSignal<string | null>(null);
  const [lightbox, setLightbox] = createSignal<{
    id: string;
    images: FileLightboxImage[];
    index: number;
  } | null>(null);
  const localFold = createFoldController();
  const fold = () => props.fold ?? localFold;
  const triggers = new Map<string, HTMLButtonElement>();
  const rowRefs = new Map<string, HTMLElement>();
  let entryCache = new Map<string, FileEntry>();
  let blockCache = new Map<string, FileBlock>();
  let lastOpener: HTMLElement | undefined;

  const entries = createMemo<FileEntry[]>(() => {
    const files = props.files;
    const next = new Map<string, FileEntry>();
    const list: FileEntry[] = [];
    for (const id of props.ids) {
      const file = files[id] ?? null;
      const kind = messageFileKind(file);
      const previous = entryCache.get(id);
      const entry =
        previous && previous.file === file && previous.kind === kind
          ? previous
          : { id, file, kind };
      next.set(id, entry);
      list.push(entry);
    }
    entryCache = next;
    return list;
  });

  const imageEntries = createMemo(() => entries().filter((entry) => entry.kind === "image"));

  const blocks = createMemo<FileBlock[]>(() => {
    const segments = segmentEntries(entries());
    const descriptors = props.documentGroups ?? [];
    const messageId = props.messageId ?? "";
    const chatId = props.chatId ?? "";
    const nextCache = new Map<string, FileBlock>();
    const blocks: FileBlock[] = [];
    const pushSingle = (entry: FileEntry) => {
      const key = `single:${entry.id}:${entry.kind}`;
      let block = blockCache.get(key);
      if (!block || block.kind !== "single") {
        const [entrySignal, setEntry] = createSignal(entry, { ownedWrite: true });
        block = { kind: "single", key, entry: entrySignal, setEntry };
      } else if (block.entry() !== entry) {
        block.setEntry(entry);
      }
      nextCache.set(key, block);
      blocks.push(block);
    };
    for (const segment of segments) {
      if (segment.kind === "images") {
        const key = `images:${chatId}:${messageId}:${segment.entries[0]?.id ?? ""}`;
        let block = blockCache.get(key);
        if (!block || block.kind !== "images") {
          const [entriesSignal, setEntries] = createSignal(segment.entries, { ownedWrite: true });
          block = { kind: "images", key, entries: entriesSignal, setEntries };
        } else if (!sameEntryList(block.entries(), segment.entries)) {
          block.setEntries(segment.entries);
        }
        nextCache.set(key, block);
        blocks.push(block);
        continue;
      }
      if (segment.kind === "documents" && props.enhanced === true) {
        const segmentIds = segment.entries.map((entry) => entry.id);
        const external = descriptors.find((group) =>
          group.parts.some(
            (partItem) =>
              partItem.messageId === messageId && sameIdList(partItem.fileIds, segmentIds),
          ),
        );
        const group = external ?? localDocumentGroup(segment.entries, messageId, chatId);
        // A cross-Message group is one sheet in its first Message; a later
        // Message keeps its article but renders no duplicate sheet.
        if (group.firstMessageId !== messageId) continue;
        // Key this Message's sheet by its own identity so joining or extending
        // a cross-Message group updates the descriptor without remounting the
        // rows the reader may be using.
        const key = `documents:${chatId}:${messageId}:${segmentIds[0] ?? ""}`;
        let block = blockCache.get(key);
        if (!block || block.kind !== "documents") {
          const [groupSignal, setGroup] = createSignal(group, { ownedWrite: true });
          block = { kind: "documents", key, group: groupSignal, setGroup };
        } else {
          block.setGroup(group);
        }
        nextCache.set(key, block);
        blocks.push(block);
        continue;
      }
      if (segment.kind === "documents") {
        for (const entry of segment.entries) pushSingle(entry);
        continue;
      }
      pushSingle(segment.entry);
    }
    blockCache = nextCache;
    return blocks;
  });

  function markImageFailed(id: string) {
    setFailedImages((current) => (current[id] === true ? current : { ...current, [id]: true }));
  }

  function retryImage(id: string) {
    setFailedImages((current) => {
      if (current[id] !== true) return current;
      const { [id]: _removed, ...rest } = current;
      return rest;
    });
    setRetrySeeds((current) => ({ ...current, [id]: (current[id] ?? 0) + 1 }));
  }

  function noteImageSize(id: string, image: HTMLImageElement) {
    const width = image.naturalWidth;
    const height = image.naturalHeight;
    if (width <= 0 || height <= 0) return;
    setImageSizes((current) => {
      const previous = current[id];
      if (previous?.width === width && previous.height === height) return current;
      return { ...current, [id]: { width, height } };
    });
  }

  function imageShape(id: string): ImageShape {
    const size = imageSizes()[id];
    if (!size) return "unknown";
    if (size.height / size.width > 2.6) return "tall";
    if (size.width / size.height > 3.0) return "wide";
    return "normal";
  }

  function registerTrigger(id: string, element: HTMLButtonElement) {
    triggers.set(id, element);
  }

  function registerRow(id: string, element: HTMLElement) {
    rowRefs.set(id, element);
  }

  function focusTargetFor(id: string): HTMLElement | undefined {
    if (lastOpener?.isConnected) return lastOpener;
    const row = rowRefs.get(id);
    if (row?.isConnected) {
      if (row.matches("button:not([disabled]), a[href]")) return row;
      const control = row.querySelector<HTMLElement>(
        'button:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])',
      );
      if (control) return control;
      return row;
    }
    const trigger = triggers.get(id);
    if (trigger?.isConnected) return trigger;
    return undefined;
  }

  function openImage(event: MouseEvent, id: string) {
    const current = event.currentTarget instanceof HTMLElement ? event.currentTarget : undefined;
    const trigger = current ?? triggers.get(id);
    trigger?.focus();
    lastOpener = trigger;
    setPointerReturnId(event.detail > 0 ? id : null);
    // Snapshot the set at open time: a thumbnail that fails while the viewer
    // is open must not reshuffle the viewer onto the first image.
    const images = imageEntries().map((entry) => ({
      id: entry.id,
      name: entry.file?.name ?? t("chat.files.unknown"),
    }));
    const index = Math.max(
      0,
      imageEntries().findIndex((entry) => entry.id === id),
    );
    setLightbox({ id, images, index });
  }

  function closeImage() {
    setLightbox(null);
  }

  function onTriggerBlur(id: string) {
    if (lightbox() === null && pointerReturnId() === id) setPointerReturnId(null);
  }

  function onTriggerKey(id: string) {
    if (pointerReturnId() === id) setPointerReturnId(null);
  }

  const hasContent = () => blocks().length > 0;

  return (
    <Show when={hasContent()}>
      <div class="message-files">
        <For each={blocks()}>
          {(block) => {
            if (block.kind === "images") {
              return (
                <ImageGroup
                  block={block}
                  fold={fold()}
                  chatId={props.chatId ?? ""}
                  messageId={props.messageId ?? ""}
                  pointerReturnId={() => pointerReturnId()}
                  failed={() => failedImages()}
                  retrySeeds={() => retrySeeds()}
                  imageShape={imageShape}
                  onTriggerBlur={onTriggerBlur}
                  onTriggerKey={onTriggerKey}
                  onOpen={openImage}
                  onImageError={markImageFailed}
                  onImageLoad={noteImageSize}
                  onRetry={retryImage}
                  registerTrigger={registerTrigger}
                  registerRow={registerRow}
                />
              );
            }
            if (block.kind === "documents") {
              return <DocumentSheet block={block} fold={fold()} files={() => props.files} />;
            }
            const entry = () => block.entry();
            return (
              <Show
                when={entry().kind === "audio"}
                fallback={
                  <div
                    class="message-file-item"
                    data-file={entry().id}
                    data-source-message={props.messageId ?? ""}
                    ref={(element) => registerRow(entry().id, element)}
                  >
                    <FileCard
                      id={entry().id}
                      file={entry().file}
                      placeholderName={entry().file === null ? t("chat.files.unknown") : undefined}
                    />
                  </div>
                }
              >
                <div
                  class="message-file-item"
                  data-file={entry().id}
                  data-source-message={props.messageId ?? ""}
                  ref={(element) => registerRow(entry().id, element)}
                >
                  <AudioPlayer
                    id={entry().id}
                    file={entry().file}
                    chatId={props.chatId}
                    playback={props.playback}
                  />
                </div>
              </Show>
            );
          }}
        </For>
        <Show when={lightbox()} keyed>
          {(current) => (
            <FileLightbox
              images={current.images}
              index={current.index}
              restoreFocus={() => focusTargetFor(current.id)}
              onClose={closeImage}
            />
          )}
        </Show>
      </div>
    </Show>
  );
}
