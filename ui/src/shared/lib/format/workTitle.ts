// A background work title comes from a Bot or an older record. Empty values,
// the old internal default, raw identifiers, and retry bookkeeping describe
// machinery instead of the task, so surfaces show only a title a reader can
// recognize.

const DEFAULT_TITLES = new Set(["subagent", "subagents", "子智能体", "子代理", "子任务"]);

const RETRY_TITLE =
  /^(?:(?:托管\s*)?(?:dsh\s*)?(?:重试|retry|attempt|try)(?:\s*[（(]?\s*(?:第\s*)?\d+\s*次?\s*[)）]?)?|失败|failed|等待名额并启动(?:…|\.\.\.)?|第\s*\d+\s*次)$/i;

const PURE_ID =
  /^(?:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}|(?:sub|run|subagent)[-_][A-Za-z0-9_-]{4,}|[A-Za-z0-9]{24,})$/i;

export function cleanWorkTitle(raw: string | null | undefined): string {
  const title = raw?.trim() ?? "";
  if (title === "") return "";
  if (DEFAULT_TITLES.has(title.toLowerCase())) return "";
  if (RETRY_TITLE.test(title)) return "";
  if (PURE_ID.test(title)) return "";
  return title;
}
