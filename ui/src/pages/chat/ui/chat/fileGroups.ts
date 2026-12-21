import { flush } from "solid-js";
import type { FileSummary, Message } from "@/shared/api";
import {
  type FoldController,
  isOrdinaryDocumentMediaType,
  type MessageDocumentGroup,
  sharedTitle,
} from "@/shared/lib/chat";
import { segmentMessageFiles } from "@/shared/ui/MessageFiles";

export interface DocumentMessageInput {
  message: Message;
  fileIds: readonly string[];
  // True whenever continuity from the previous displayed row cannot be proven:
  // a time group boundary, a Card or activity row between them, a recorded
  // history gap, or a compaction mark. The pure grouping function accepts this
  // boundary from its caller so tests can inject a gap without fabricating a
  // run or a missing Message.
  breakBefore?: boolean;
}

export interface MessageDocumentGroups {
  groups: MessageDocumentGroup[];
  byMessage: Map<string, MessageDocumentGroup[]>;
}

function nonEmptyRun(message: Message): string {
  const run = message.run;
  return typeof run === "string" && run.trim() !== "" ? run : "";
}

// A Message is "pure documents" only when its whole contribution is ordinary
// document Files with metadata present, no text or caption, no Card, no
// Handoff, and no content the stream would otherwise show beside a document
// list. Such a Message can continue another Bot Message's document group; a
// mixed, failed, unknown, or metadata-pending Message stays on its own.
export function isPureDocumentMessage(
  message: Message,
  fileIds: readonly string[],
  files: Record<string, FileSummary>,
): boolean {
  if (message.author.kind !== "bot") return false;
  if (message.text.trim() !== "") return false;
  if (message.card) return false;
  if (message.handoff) return false;
  // Anything the stream would show beside the File rows keeps its Message on
  // its own: Automation attribution, Run details and its reply entry, and a
  // reply quote are never swallowed into a folded document group.
  if (message.automation) return false;
  if (message.run_summary?.has_details === true) return false;
  if (message.reply_to) return false;
  if ((message.run_summary?.created_bots?.length ?? 0) > 0) return false;
  if (fileIds.length === 0) return false;
  return fileIds.every((id) => {
    const file = files[id];
    return file !== undefined && isOrdinaryDocumentMediaType(file.media_type);
  });
}

function groupKey(chatId: string, messageId: string, firstFileId: string): string {
  return `doc:${chatId}:${messageId}:${firstFileId}`;
}

// Groups document runs across a single Chat's Messages. Within a Message,
// only consecutive ordinary documents share a group. Across Messages, only
// consecutive pure-document Bot Messages from the same Bot identity, the same
// acting identity, and the same non-empty Run join, and only when the caller
// proves there is no boundary between them. Every File row keeps its original
// Message and order; nothing is truncated at ten.
export function groupDocumentMessages(
  items: readonly DocumentMessageInput[],
  files: Record<string, FileSummary>,
  chatId: string,
): MessageDocumentGroups {
  const groups: MessageDocumentGroup[] = [];
  const byMessage = new Map<string, MessageDocumentGroup[]>();
  const addForMessage = (messageId: string, group: MessageDocumentGroup) => {
    const list = byMessage.get(messageId);
    if (list) list.push(group);
    else byMessage.set(messageId, [group]);
  };

  let openGroup: {
    group: MessageDocumentGroup;
    run: string;
    authorId: string;
    acting: string | null;
    chat: string;
    compacted: boolean;
  } | null = null;

  const startGroup = (message: Message, fileIds: readonly string[]): MessageDocumentGroup => {
    const ids = [...fileIds];
    const group: MessageDocumentGroup = {
      key: groupKey(chatId, message.id, ids[0] ?? ""),
      chatId,
      firstMessageId: message.id,
      total: ids.length,
      foldable: false,
      topic: "",
      fileIds: [...ids],
      parts: [{ messageId: message.id, fileIds: [...ids], startIndex: 0 }],
    };
    groups.push(group);
    return group;
  };

  for (const item of items) {
    const { message } = item;
    const fileIds = [...item.fileIds];
    const pure = isPureDocumentMessage(message, fileIds, files);
    if (!pure) openGroup = null;
    if (pure) {
      const run = nonEmptyRun(message);
      const acting = message.acting ?? null;
      const canJoin =
        openGroup !== null &&
        item.breakBefore !== true &&
        run !== "" &&
        openGroup.run === run &&
        openGroup.authorId === message.author.id &&
        openGroup.acting === acting &&
        openGroup.chat === message.chat &&
        !openGroup.compacted;
      if (canJoin && openGroup) {
        const group = openGroup.group;
        const startIndex = group.fileIds.length;
        group.parts.push({ messageId: message.id, fileIds, startIndex });
        group.fileIds.push(...fileIds);
        group.total = group.fileIds.length;
        addForMessage(message.id, group);
        continue;
      }
      const group = startGroup(message, fileIds);
      openGroup = {
        group,
        run,
        authorId: message.author.id,
        acting,
        chat: message.chat,
        compacted: message.compacted === true,
      };
      addForMessage(message.id, group);
      continue;
    }

    const segments = segmentMessageFiles(fileIds, files);
    for (const segment of segments) {
      if (segment.kind !== "documents") continue;
      const docIds = segment.entries.map((entry) => entry.id);
      const group = startGroup(message, docIds);
      addForMessage(message.id, group);
    }
  }

  for (const group of groups) {
    group.total = group.fileIds.length;
    group.foldable = group.total >= 4;
    group.topic = group.foldable
      ? sharedTitle(group.fileIds.map((id) => files[id]?.name ?? ""))
      : "";
  }
  return { groups, byMessage };
}

function findArticle(root: ParentNode, messageId: string): HTMLElement | null {
  for (const article of Array.from(root.querySelectorAll<HTMLElement>("article[data-message]"))) {
    if (article.dataset.message === messageId) return article;
  }
  return null;
}

function findFileRow(root: ParentNode, messageId: string, fileId: string): HTMLElement | null {
  // A cross-Message group renders every row in its first Message's one sheet;
  // each row names the Message it came from so the original Message + File
  // identity still locates the real row.
  for (const row of Array.from(root.querySelectorAll<HTMLElement>("[data-file]"))) {
    if (row.dataset.file === fileId && row.dataset.sourceMessage === messageId) return row;
  }
  // Rows from a caller that only scopes its article keep that fallback.
  const article = findArticle(root, messageId);
  if (!article) return null;
  for (const row of Array.from(article.querySelectorAll<HTMLElement>("[data-file]"))) {
    if (row.dataset.file === fileId && row.dataset.sourceMessage === undefined) return row;
  }
  return null;
}

export interface LocatedDocumentFile {
  row: HTMLElement | null;
  groupKey: string | null;
  foldable: boolean;
  // True when locating had to open the group automatically (not a reader's toggle).
  autoExpanded: boolean;
  // Resolves after Solid commits the automatic-open write (the helper flushes
  // in a microtask). Await it before measuring layout, scrolling, or focusing
  // the row; never measure synchronously in the same turn as the call.
  ready: Promise<void>;
}

// The fold state a row lives under. A document row belongs to its
// `[data-doc-group]` sheet; an enhanced image row belongs to its
// `.message-images[data-enhanced]` group, whose own `data-fold-key` is the key
// the ImageGroup rendered with (never an index or a file name).
export function expandRowGroup(row: HTMLElement, controller: FoldController): LocatedDocumentFile {
  let groupKey: string | null = null;
  let foldable = false;
  const sheet = row.closest<HTMLElement>("[data-doc-group]");
  const images =
    sheet === null ? row.closest<HTMLElement>('.message-images[data-enhanced="true"]') : null;
  if (sheet !== null) {
    groupKey = sheet.dataset.docGroup ?? null;
    foldable = sheet.dataset.foldable === "true";
  } else if (images !== null) {
    groupKey = images.dataset.foldKey ?? null;
    foldable = images.dataset.foldable === "true";
  }
  let autoExpanded = false;
  if (groupKey !== null && foldable) {
    autoExpanded = controller.autoExpand(groupKey, true);
  }
  const ready = new Promise<void>((resolve) => {
    queueMicrotask(() => {
      flush();
      resolve();
    });
  });
  return { row, groupKey, foldable, autoExpanded, ready };
}

// Finds the real DOM row for a Message + File, including a row that belongs to
// another Message of a cross-Message group (its data-source-message names that
// Message). Hidden rows stay in the DOM for this lookup.
export function locateDocumentRow(
  root: ParentNode,
  messageId: string,
  fileId: string,
): HTMLElement | null {
  return findFileRow(root, messageId, fileId);
}

// Makes a located row visible first: when it belongs to a folded group that is
// closed, the group opens with the automatic marker (a reader's manual toggle
// clears that marker). The caller owns scrolling and focus, and must await
// `ready` before measuring layout or moving to the row; the automatic open is
// committed after Solid's pending flush rather than synchronously inside the
// calling event handler.
export function revealDocumentFile(options: {
  root: ParentNode;
  messageId: string;
  fileId: string;
  controller: FoldController;
}): LocatedDocumentFile {
  const row = findFileRow(options.root, options.messageId, options.fileId);
  if (!row) {
    return {
      row: null,
      groupKey: null,
      foldable: false,
      autoExpanded: false,
      ready: Promise.resolve(),
    };
  }
  return expandRowGroup(row, options.controller);
}

function findSourceRow(root: ParentNode, messageId: string): HTMLElement | null {
  for (const row of Array.from(
    root.querySelectorAll<HTMLElement>("[data-file][data-source-message]"),
  )) {
    if (row.dataset.sourceMessage === messageId) return row;
  }
  return null;
}

function articleHasContent(article: HTMLElement): boolean {
  const body = article.querySelector(".chat__body");
  if (body !== null) return body.childElementCount > 0;
  return article.textContent?.trim() !== "";
}

// Where a Message's reading paper actually sits. A cross-Message document
// group keeps the later Message's article as an empty continuation; its real
// rows live in the first Message's one sheet and name their source Message.
// A deep link or locate that names the continuation lands on the first real
// row instead of a zero-height article.
export function messagePaperTarget(root: ParentNode, messageId: string): HTMLElement | null {
  const article = findArticle(root, messageId);
  if (article !== null && articleHasContent(article)) return article;
  const source = findSourceRow(root, messageId);
  if (source !== null) return source;
  return article;
}

// The Page Card a Message carries, or its own metadata placeholder while the
// Card's `page_show` answer is still on its way.
export function locatePageCard(
  root: ParentNode,
  messageId: string,
  pageId: string,
): HTMLElement | null {
  const paper = messagePaperTarget(root, messageId);
  if (paper === null) return null;
  const scope = paper.closest("article") ?? paper;
  for (const card of Array.from(scope.querySelectorAll<HTMLElement>("[data-page]"))) {
    if (card.dataset.page === pageId) return card;
  }
  return scope.querySelector<HTMLElement>(".page-card");
}
