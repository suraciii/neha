import { t } from "@/shared/i18n";

// The compact wording one background Subagent uses in a header or a Thread.
export function backgroundStatus(status: string): string {
  if (status === "queued") return t("chat.background.status.queued");
  if (status === "waiting") return t("chat.background.status.waiting");
  return t("chat.background.status.running");
}

export function backgroundItem(item: { title: string; status: string }): string {
  return t("chat.background.item", {
    title: item.title,
    status: backgroundStatus(item.status),
  });
}
