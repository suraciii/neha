import { createSignal } from "solid-js";

export type GroupView = "stream" | "board" | "threads" | "canvas";

// The views that own the conversation surface. Canvas is opened as a dialog
// over whichever one is active, so it is retained in the request type without
// becoming a group view preference.
export type GroupMainView = Exclude<GroupView, "canvas">;

/** A view another surface asked one Group to show. */
export interface GroupViewRequest {
  group: string;
  view: GroupView;
}

/** A request from another surface to open one Group's Members sheet. */
export interface GroupMembersRequest {
  group: string;
  request: number;
}

const GROUP_VIEW_KEY_PREFIX = "neha.group.view.";

function storageKey(accountId: string, groupId: string): string {
  return `${GROUP_VIEW_KEY_PREFIX}${accountId}:${groupId}`;
}

export type GroupViewDot = "default" | "waiting";

export function readGroupViewPreference(accountId: string, groupId: string): GroupMainView {
  try {
    const stored = globalThis.localStorage?.getItem(storageKey(accountId, groupId));
    return stored === "board" || stored === "threads" ? stored : "stream";
  } catch {
    return "stream";
  }
}

export function writeGroupViewPreference(
  accountId: string,
  groupId: string,
  view: GroupMainView,
): void {
  try {
    if (view === "stream") {
      globalThis.localStorage?.removeItem(storageKey(accountId, groupId));
    } else {
      globalThis.localStorage?.setItem(storageKey(accountId, groupId), view);
    }
  } catch {
    // Private browsing or blocked storage keeps the in-memory view without failing.
  }
}

// The top-level view switch appears once a Group has something to switch
// between, or whenever it is already on a non-stream view. That last term
// keeps the control (and its way back to the stream) reachable if storage
// reopens an otherwise quiet Group on Threads or Board.
export function showGroupViewSwitch(input: {
  hasThreads: boolean;
  hasTasks: boolean;
  groupView: GroupMainView;
}): boolean {
  return input.hasThreads || input.hasTasks || input.groupView !== "stream";
}

// Pure group chats never expose Board noise. A Group that is already on Board
// keeps the Board item so the switch can leave it even before tasks arrive.
export function groupViewTabValues(input: {
  hasTasks: boolean;
  groupView: GroupMainView;
}): GroupMainView[] {
  return input.hasTasks || input.groupView === "board"
    ? ["stream", "threads", "board"]
    : ["stream", "threads"];
}

// Waiting outranks unread on the Threads item while another view is open.
export function groupViewThreadsDot(input: {
  groupView: GroupMainView;
  hasWaitingThread: boolean;
  unreadThreadCount: number;
}): GroupViewDot | undefined {
  if (input.groupView === "threads") return undefined;
  if (input.hasWaitingThread) return "waiting";
  if (input.unreadThreadCount > 0) return "default";
  return undefined;
}

// The pending request a surface outside the Chat made for a Group. It carries
// the Group and view themselves, so opening the Canvas does not depend on the
// preference reaching localStorage. An open Chat applies it in place; a Chat
// that mounts later applies it as the Group arrives.
const [request, setRequest] = createSignal<GroupViewRequest | null>(null);

export function groupViewRequest(): GroupViewRequest | null {
  return request();
}

export function clearGroupViewRequest(): void {
  setRequest(null);
}

// Opens a Group view or its Canvas from another surface, such as a search
// result.
export function requestGroupView(group: string, view: GroupView): void {
  setRequest({ group, view });
}
