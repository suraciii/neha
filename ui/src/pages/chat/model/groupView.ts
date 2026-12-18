import { createSignal } from "solid-js";

export type GroupView = "stream" | "threads" | "canvas";

// The views that share the conversation surface. Canvas is a view of its own,
// but on a wide viewport it opens beside one of these rather than replacing it,
// so the client remembers both.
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

// Opens a Group at one of its views from another surface, such as a search
// result. A Group always starts in its message stream; only an explicit request
// opens the Canvas or Thread directory, so a prior visit never hides the chat.
export function requestGroupView(group: string, view: GroupView): void {
  setRequest({ group, view });
}
