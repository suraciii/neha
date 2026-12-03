export type GroupView = "stream" | "threads" | "board";

// The browser origin already separates Spaces, so the Group id is the only
// per-Space key this preference needs. Storage is optional: a blocked or full
// localStorage must not stop the Group from opening.
function keyFor(group: string): string {
  return `neha.group_view.${group}`;
}

export function readGroupView(group: string): GroupView {
  try {
    const stored = localStorage.getItem(keyFor(group));
    return stored === "threads" || stored === "board" ? stored : "stream";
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
