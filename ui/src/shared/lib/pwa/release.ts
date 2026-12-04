/** The client build this page runs, as stamped into its own HTML. */
export function pageRelease(): string | null {
  const meta = document.querySelector('meta[name="neha-build"]');
  const content = meta?.getAttribute("content")?.trim();
  return content ? content : null;
}
