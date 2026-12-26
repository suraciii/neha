import type { Accessor, Setter } from "solid-js";
import { createEffect, createMemo, createSignal, For, Show } from "solid-js";
import { FileCard, FileLightbox, type FileLightboxImage, fileThumbUrl } from "@/entities/file";
import type { FileSummary } from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  createFoldController,
  type FoldController,
  type MessageDocumentGroup,
  sharedTitle,
} from "@/shared/lib/chat";
import type { AudioPlaybackController } from "@/shared/lib/interaction";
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
  // The single-Chat reading enhancements (foldable image groups and document
  // lists). Group Chats, Threads, and TaskThreads leave this off and keep the
  // original rendering.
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

function imageGroupLayout(count: number): "single" | "two" | "three" {
  if (count <= 1) return "single";
  return count <= 4 ? "two" : "three";
}

function sameEntryList(left: readonly FileEntry[], right: readonly FileEntry[]): boolean {
  return left.length === right.length && left.every((entry, index) => entry === right[index]);
}

function sameIdList(left: readonly string[], right: readonly string[]): boolean {
  return left.length === right.length && left.every((id, index) => id === right[index]);
}

function imageSrc(id: string): string {
  return fileThumbUrl(id, "md");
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
  onTriggerBlur: (id: string) => void;
  onTriggerKey: (id: string) => void;
  onOpen: (event: MouseEvent, id: string) => void;
  onError: (id: string) => void;
  registerTrigger: (id: string, element: HTMLButtonElement) => void;
  registerRow: (id: string, element: HTMLElement) => void;
}) {
  const entries = () => props.block.entries();
  const count = () => entries().length;
  const foldKey = () => imageGroupKey(props.chatId, props.messageId, entries()[0]?.id ?? "");
  const foldable = () => count() > 1;
  const open = () => props.fold.isOpen(foldKey(), foldable());
  const displayName = (entry: FileEntry) => entry.file?.name ?? t("chat.files.unknown");
  const toggle = () => props.fold.toggle(foldKey(), true);

  return (
    <div
      class="message-images"
      data-enhanced="true"
      data-layout={imageGroupLayout(count())}
      data-open={open() ? "true" : "false"}
      data-fold-key={foldKey()}
      data-foldable={foldable() ? "true" : "false"}
    >
      <Show when={foldable()}>
        <button
          class="message-images__stack"
          type="button"
          data-stack={count() === 2 ? "two" : "three"}
          aria-label={
            count() === 2
              ? t("chat.images.compareStack")
              : t("chat.images.expand", { count: count() })
          }
          onClick={toggle}
        >
          <For each={entries().slice(0, count() === 2 ? 2 : 3)}>
            {(entry) => (
              <img
                class="message-images__stack-img"
                src={imageSrc(entry.id)}
                alt=""
                aria-hidden="true"
                loading="lazy"
                decoding="async"
                onError={() => props.onError(entry.id)}
              />
            )}
          </For>
        </button>
      </Show>
      <div class="message-images__prints">
        <For each={entries()}>
          {(entry, index) => (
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
                src={imageSrc(entry.id)}
                alt={displayName(entry)}
                loading="lazy"
                decoding="async"
                onError={() => props.onError(entry.id)}
              />
            </button>
          )}
        </For>
      </div>
      <Show when={foldable()}>
        <button
          class="message-images__toggle"
          type="button"
          aria-expanded={open() ? "true" : "false"}
          onClick={toggle}
        >
          <Show
            when={open()}
            fallback={
              <>
                <Icon name={count() === 2 ? "columns" : "layers"} size="sm" />
                <span>
                  {count() === 2
                    ? t("chat.images.compare")
                    : t("chat.images.viewAll", { count: count() })}
                </span>
              </>
            }
          >
            <Icon name="collapse" size="sm" />
            <span>{t("chat.images.collapse")}</span>
          </Show>
        </button>
      </Show>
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

// A Message's Files in their recorded order. Without `enhanced`, this keeps
// the original group-Chat and TaskThread rendering exactly: one natural image,
// 2–4 in two grid columns, 5–10 in three; audio plays inline; PDFs open the
// isolated reader; other types keep the download card. With `enhanced`, the
// single Chat folds image groups by their own content width and groups
// consecutive ordinary documents into one paper list with a foldable header.
export default function MessageFiles(props: MessageFilesProps) {
  const [failedImages, setFailedImages] = createSignal<Record<string, boolean>>({});
  const [imageOrientations, setImageOrientations] = createSignal<
    Record<string, "portrait" | "landscape">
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

  const entries = createMemo<FileEntry[]>(() => {
    const failed = failedImages();
    const next = new Map<string, FileEntry>();
    const list: FileEntry[] = [];
    for (const id of props.ids) {
      const file = props.files[id] ?? null;
      const failedImage = failed[id] === true;
      const kind = messageFileKind(file, failedImage);
      const previous = entryCache.get(id);
      const entry =
        previous &&
        previous.file === file &&
        previous.kind === kind &&
        previous.failedImage === failedImage
          ? previous
          : { id, file, kind, failedImage };
      next.set(id, entry);
      list.push(entry);
    }
    entryCache = next;
    return list;
  });

  const imageEntries = createMemo(() => entries().filter((entry) => entry.kind === "image"));

  // The original grouping: consecutive images share one grid; everything else
  // stands alone.
  const defaultGroups = createMemo(() => {
    const result: Array<
      { kind: "images"; entries: FileEntry[] } | { kind: "single"; entry: FileEntry }
    > = [];
    for (const entry of entries()) {
      if (entry.kind !== "image") {
        result.push({ kind: "single", entry });
        continue;
      }
      const last = result[result.length - 1];
      if (last?.kind === "images") last.entries.push(entry);
      else result.push({ kind: "images", entries: [entry] });
    }
    return result;
  });

  const enhancedBlocks = createMemo<FileBlock[]>(() => {
    if (props.enhanced !== true) return [];
    const segments = segmentEntries(entries());
    const descriptors = props.documentGroups ?? [];
    const messageId = props.messageId ?? "";
    const chatId = props.chatId ?? "";
    const nextCache = new Map<string, FileBlock>();
    const blocks: FileBlock[] = [];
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
      if (segment.kind === "documents") {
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
      const entry = segment.entry;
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
    }
    blockCache = nextCache;
    return blocks;
  });

  function markFailed(id: string) {
    setFailedImages((current) => ({ ...current, [id]: true }));
  }

  function noteImageSize(id: string, image: HTMLImageElement) {
    const orientation: "portrait" | "landscape" =
      image.naturalWidth > image.naturalHeight ? "landscape" : "portrait";
    setImageOrientations((current) =>
      current[id] === orientation ? current : { ...current, [id]: orientation },
    );
  }

  function registerTrigger(id: string, element: HTMLButtonElement) {
    triggers.set(id, element);
  }

  function registerRow(id: string, element: HTMLElement) {
    rowRefs.set(id, element);
  }

  function focusTargetFor(id: string): HTMLElement | undefined {
    const trigger = triggers.get(id);
    if (trigger?.isConnected && trigger.closest("[hidden]") === null) return trigger;
    const row = rowRefs.get(id);
    if (row?.isConnected && row.closest("[hidden]") === null) {
      if (row.matches("button:not([disabled]), a[href]")) return row;
      const control = row.querySelector<HTMLElement>(
        'button:not([disabled]), a[href], [tabindex]:not([tabindex="-1"])',
      );
      if (control && control.closest("[hidden]") === null) return control;
      return row;
    }
    return undefined;
  }

  function openImage(event: MouseEvent, id: string) {
    const trigger = triggers.get(id);
    trigger?.focus();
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

  const defaultView = () => (
    <For each={defaultGroups()}>
      {(group) => (
        <Show
          when={group.kind === "images"}
          fallback={
            <Show when={group.kind === "single" ? group.entry : null}>
              {(entry) => (
                <Show
                  when={entry().kind === "audio"}
                  fallback={
                    <FileCard id={entry().id} file={entry().file} preview={!entry().failedImage} />
                  }
                >
                  <AudioPlayer id={entry().id} file={entry().file} />
                </Show>
              )}
            </Show>
          }
        >
          <div
            class="message-images"
            data-layout={imageGroupLayout(group.kind === "images" ? group.entries.length : 0)}
            data-image-orientation={
              group.kind === "images" && group.entries.length === 1
                ? (imageOrientations()[group.entries[0]?.id ?? ""] ?? "portrait")
                : undefined
            }
          >
            <For each={group.kind === "images" ? group.entries : []}>
              {(entry) => (
                <button
                  class="message-image"
                  type="button"
                  ref={(element) => {
                    registerTrigger(entry.id, element);
                  }}
                  aria-label={t("chat.file.view", {
                    name: entry.file?.name ?? entry.id,
                  })}
                  data-pointer-return={pointerReturnId() === entry.id ? "true" : undefined}
                  onBlur={() => onTriggerBlur(entry.id)}
                  onKeyDown={() => onTriggerKey(entry.id)}
                  onClick={(event) => openImage(event, entry.id)}
                >
                  <img
                    class="message-image__img"
                    src={imageSrc(entry.id)}
                    alt={entry.file?.name ?? entry.id}
                    loading="lazy"
                    decoding="async"
                    onLoad={(event) => noteImageSize(entry.id, event.currentTarget)}
                    onError={() => markFailed(entry.id)}
                  />
                </button>
              )}
            </For>
          </div>
        </Show>
      )}
    </For>
  );

  const enhancedView = () => (
    <For each={enhancedBlocks()}>
      {(block) => {
        if (block.kind === "images") {
          return (
            <ImageGroup
              block={block}
              fold={fold()}
              chatId={props.chatId ?? ""}
              messageId={props.messageId ?? ""}
              pointerReturnId={() => pointerReturnId()}
              onTriggerBlur={onTriggerBlur}
              onTriggerKey={onTriggerKey}
              onOpen={openImage}
              onError={markFailed}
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
                  preview={!entry().failedImage}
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
  );

  const hasContent = () =>
    props.enhanced === true ? enhancedBlocks().length > 0 : props.ids.length > 0;

  return (
    <Show when={hasContent()}>
      <div class="message-files">
        <Show when={props.enhanced === true} fallback={defaultView()}>
          {enhancedView()}
        </Show>
        <Show when={lightbox()} keyed>
          {(current) => (
            <FileLightbox
              images={current.images}
              index={current.index}
              restoreFocus={props.enhanced === true ? () => focusTargetFor(current.id) : undefined}
              onClose={closeImage}
            />
          )}
        </Show>
      </div>
    </Show>
  );
}
