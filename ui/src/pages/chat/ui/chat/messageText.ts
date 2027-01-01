import { plainPreview } from "@/shared/lib/format";

// The first `pre` in one Message, as the raw code the message's copy button
// would write. A diff block keeps its line text in spans, so its lines are
// joined explicitly instead of reading textContent without separators.
export function messageCodeText(root: Element | null): string | null {
  if (!root) return null;
  const pre = root.querySelector<HTMLElement>("pre");
  if (!pre) return null;
  const block = pre.closest<HTMLElement>(".md-code");
  if (block?.classList.contains("md-code--diff")) {
    const lines = Array.from(block.querySelectorAll<HTMLElement>(".md-diff-line")).map(
      (line) => line.textContent ?? "",
    );
    return lines.join("\n");
  }
  return pre.querySelector("code")?.textContent ?? pre.textContent ?? "";
}

// One plain-text line for a Sheet header or an accessible name. The CSS clips
// the line itself; this keeps the underlying text single-line and bounded.
export function messageExcerpt(text: string | null | undefined): string {
  if (!text) return "";
  return plainPreview(text);
}
