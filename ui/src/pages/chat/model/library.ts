// What one Bot's Library shows: the Pages the caller may read, the Files the
// Bot delivered in Chats the caller may read, and the viewer's own pins. The
// record is the Space's; a pin is this browser's preference and writes nothing.

import type { FileSummary, PageSummary } from "@/shared/api";
import { zonedDayNumber } from "@/shared/lib/format";
import { effectiveTimeZone } from "@/shared/lib/timeZone";

// The four narrowings the Library offers. Shared names the Pages the caller
// reads as someone other than their owner; it never names a File.
export type LibraryFilter = "all" | "pages" | "files" | "shared";

// The groups, in the order the Library draws them: pinned items first, then the
// remaining rows by when the Space last reported them.
export type LibraryGroupId = "pinned" | "today" | "week" | "older";

export type LibraryItem =
  | { kind: "page"; id: string; page: PageSummary }
  | { kind: "file"; id: string; file: FileSummary };

export interface LibraryGroup {
  id: LibraryGroupId;
  items: LibraryItem[];
}

export const LIBRARY_FILTERS: readonly LibraryFilter[] = ["all", "pages", "files", "shared"];

// Every item the answer holds, Pages before Files until the groups sort them.
export function libraryItems(pages: PageSummary[], files: FileSummary[]): LibraryItem[] {
  return [
    ...pages.map((page): LibraryItem => ({ kind: "page", id: page.id, page })),
    ...files.map((file): LibraryItem => ({ kind: "file", id: file.id, file })),
  ];
}

// The item's identity in the viewer's pins. The kind keeps a Page and a File
// that share an identifier apart.
export function itemKey(item: LibraryItem): string {
  return `${item.kind}:${item.id}`;
}

// What the record last said about the item: a Page's save or rename, or when
// the File arrived. A time the record cannot parse sorts as the oldest.
export function itemTime(item: LibraryItem): number {
  const value = item.kind === "page" ? item.page.updated : item.file.at;
  const time = Date.parse(value);
  return Number.isFinite(time) ? time : Number.NEGATIVE_INFINITY;
}

// What the row names: the Page's current title or the File's name.
export function itemName(item: LibraryItem): string {
  return item.kind === "page" ? item.page.title : item.file.name;
}

// The items one narrowing shows. Shared is a Page narrowing: a caller's own
// Pages are not shared, and an answer lists only Pages the caller may read.
export function filterLibrary(
  items: LibraryItem[],
  filter: LibraryFilter,
  viewer: string,
): LibraryItem[] {
  if (filter === "all") return items;
  if (filter === "pages") return items.filter((item) => item.kind === "page");
  if (filter === "files") return items.filter((item) => item.kind === "file");
  return items.filter((item) => item.kind === "page" && item.page.owner !== viewer);
}

// The newest first, with the pin key as a stable tie-break.
function newestFirst(left: LibraryItem, right: LibraryItem): number {
  const leftTime = itemTime(left);
  const rightTime = itemTime(right);
  if (leftTime !== rightTime) {
    // A time the record cannot parse sorts as the oldest.
    if (leftTime === Number.NEGATIVE_INFINITY) return 1;
    if (rightTime === Number.NEGATIVE_INFINITY) return -1;
    return rightTime - leftTime;
  }
  return itemKey(left).localeCompare(itemKey(right));
}

// The day's place in a Monday-first week: Monday 0 through Sunday 6.
function weekdayOrdinal(day: number): number {
  return (((day + 3) % 7) + 7) % 7;
}

// The groups the Library draws for one list of items. A pinned item appears in
// the pinned group and nowhere else; the rest fall into Today, This week, and
// Older by the viewer's zone, newest first.
export function groupLibrary(
  items: LibraryItem[],
  pins: ReadonlySet<string>,
  now: Date = new Date(),
  tz: string = effectiveTimeZone(),
): LibraryGroup[] {
  const pinned: LibraryItem[] = [];
  const rest: LibraryItem[] = [];
  for (const item of items) {
    if (pins.has(itemKey(item))) pinned.push(item);
    else rest.push(item);
  }

  // Calendar-day numbers, not midnights: a DST day is 23 or 25 hours long and
  // would otherwise shift the day and week boundaries.
  const today = zonedDayNumber(now, tz);
  const week = today - weekdayOrdinal(today);
  const buckets: Record<Exclude<LibraryGroupId, "pinned">, LibraryItem[]> = {
    today: [],
    week: [],
    older: [],
  };
  for (const item of rest) {
    const time = itemTime(item);
    // A time the record cannot parse sorts as the oldest rather than reaching
    // the formatter as an invalid date.
    if (!Number.isFinite(time)) {
      buckets.older.push(item);
      continue;
    }
    const day = zonedDayNumber(new Date(time), tz);
    if (day >= today) buckets.today.push(item);
    else if (day >= week) buckets.week.push(item);
    else buckets.older.push(item);
  }

  const groups: LibraryGroup[] = [];
  if (pinned.length > 0) groups.push({ id: "pinned", items: pinned.sort(newestFirst) });
  for (const id of ["today", "week", "older"] as const) {
    const group = buckets[id];
    if (group.length > 0) groups.push({ id, items: group.sort(newestFirst) });
  }
  return groups;
}

// Where one viewer's pins for one Bot live. The account and the Bot are both
// named, so two readers on one browser profile keep their own pins.
export function pinStorageKey(account: string, bot: string): string {
  return `neha.library.pins:${account}:${bot}`;
}

// The pins this viewer left for one Bot. A browser that blocks storage, keeps
// another shape, or holds a broken value simply has no pins: a pin is a
// preference, so a read never fails the Library.
export function readPins(key: string): Set<string> {
  try {
    const raw = localStorage.getItem(key);
    if (raw === null) return new Set();
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return new Set();
    return new Set(parsed.filter((value): value is string => typeof value === "string"));
  } catch {
    return new Set();
  }
}

// Keeps the pins for the next visit. Storage may be full or blocked; a pin that
// cannot be kept still holds for this visit because the caller keeps its own
// copy in memory.
export function writePins(key: string, pins: ReadonlySet<string>): void {
  try {
    localStorage.setItem(key, JSON.stringify([...pins].sort()));
  } catch {
    // The preference stays in memory for this visit.
  }
}

// Where one File downloads from. The row links to this same-origin route; the
// Library never reads a File's bytes into the page.
export function fileDownloadUrl(file: string): string {
  return `/api/files/${encodeURIComponent(file)}`;
}
