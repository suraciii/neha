// What one Bot's Library shows: the Pages the caller may read, the Files the
// Bot delivered in Chats the caller may read, and the reader's own pins. The
// record is the Space's, and so is a pin: the Space keeps it for the reader
// across every device, and the Library only asks for it to change.

import type { FileSummary, LibraryPinKey, PageSummary } from "@/shared/api";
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

// The item's identity among the reader's pins. The kind keeps a Page and a
// File that share an identifier apart.
export function itemKey(item: LibraryItem): string {
  return `${item.kind}:${item.id}`;
}

// The same identity for a pin as the Space names it.
export function pinKey(pin: LibraryPinKey): string {
  return `${pin.item_kind}:${pin.item_id}`;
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

// The items whose Page title or File name carries the words, whatever the
// case, so a reader finds "Report" by typing "rep". Empty words keep every
// item.
export function searchLibrary(items: LibraryItem[], query: string): LibraryItem[] {
  const needle = query.trim().toLowerCase();
  if (needle === "") return items;
  return items.filter((item) => itemName(item).toLowerCase().includes(needle));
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

// Where an earlier build kept one viewer's pins for one Bot, in this browser
// alone. The Space keeps pins now; the key is read once to carry those pins
// over and then cleared.
export function pinStorageKey(account: string, bot: string): string {
  return `neha.library.pins:${account}:${bot}`;
}

// The pins an earlier build left in this browser, as `kind:id` keys, or null
// when the browser keeps none for the key. A browser that blocks storage or
// holds a broken value simply has no pins to carry over.
export function readLegacyPins(key: string): string[] | null {
  let raw: string | null;
  try {
    raw = localStorage.getItem(key);
  } catch {
    return null;
  }
  if (raw === null) return null;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (!Array.isArray(parsed)) return [];
    return parsed.filter((value): value is string => typeof value === "string");
  } catch {
    return [];
  }
}

// Forgets the pins an earlier build kept, once the Space holds them. Storage
// may be blocked; the key then simply stays, and the next visit tries again.
export function clearLegacyPins(key: string): void {
  try {
    localStorage.removeItem(key);
  } catch {
    // The key stays for the next visit.
  }
}

// The pin a `kind:id` key names, or null when the key names no kind the Space
// knows.
export function pinOfKey(key: string): LibraryPinKey | null {
  const at = key.indexOf(":");
  if (at <= 0) return null;
  const kind = key.slice(0, at);
  const id = key.slice(at + 1);
  if (id === "" || (kind !== "page" && kind !== "file")) return null;
  return { item_kind: kind, item_id: id };
}

// Where one File downloads from. The row links to this same-origin route; the
// Library never reads a File's bytes into the page.
export function fileDownloadUrl(file: string): string {
  return `/api/files/${encodeURIComponent(file)}`;
}
