//! Console display formatting shared by its views.

import { locale, t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";

export function invitationTime(microseconds: number): string {
  const date = new Date(Math.floor(microseconds / 1_000));
  return Number.isNaN(date.getTime()) ? "" : dateTimeLabel(date.toISOString(), locale());
}

export function statusLabel(status: string): string {
  if (status === "active") return t("console.admin.status.active");
  if (status === "disabled") return t("console.admin.status.disabled");
  if (status === "deleted") return t("console.admin.status.deleted");
  if (status === "creating") return t("console.admin.status.creating");
  return status;
}
