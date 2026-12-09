import { createSignal } from "solid-js";

export type GroupView = "stream" | "threads" | "board" | "canvas";

// The three views that share the conversation surface. Canvas is the fourth
// view, but on a wide viewport it opens beside one of these rather than
// replacing it, so the client remembers both.
export type GroupMainView = Exclude<GroupView, "canvas">;

/** A view another surface asked one Group to show. */
export interface GroupViewRequest {
  group: string;
  view: GroupView;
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

// The browser origin already separates Spaces, so the Group id is the only
// per-Space key this preference needs. Storage is optional: a blocked or full
// localStorage must not stop the Group from opening.
function keyFor(group: string): string {
  return `neha.group_view.${group}`;
}

export function readGroupView(group: string): GroupView {
  try {
    const stored = localStorage.getItem(keyFor(group));
    return stored === "threads" || stored === "board" || stored === "canvas" ? stored : "stream";
  } catch {
    return "stream";
  }
}

export function writeGroupView(group: string, view: GroupView): void {
  try {
    localStorage.setItem(keyFor(group), view);
  } catch {
    // The view still changes for this visit when the browser refuses storage.
  }
}

// Opens a Group at one of its views from another surface, such as a search
// result: the preference is stored for the next mount and the open Chat is
// told to show it now.
export function requestGroupView(group: string, view: GroupView): void {
  writeGroupView(group, view);
  setRequest({ group, view });
}
