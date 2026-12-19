import { createSignal } from "solid-js";

export type GroupView = "stream" | "threads" | "canvas";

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
// result. A Group always starts in its message stream; only an explicit
// request opens the Thread directory or the Canvas dialog, so a prior visit
// never hides the chat.
export function requestGroupView(group: string, view: GroupView): void {
  setRequest({ group, view });
}
