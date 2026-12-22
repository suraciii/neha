import type { PlanEntry } from "@/shared/api";
import { t } from "@/shared/i18n";

// Both the inline history and the open plan weaken a leftover doing entry
// after completion: nothing is still working on it.
export function planStateOf(state: PlanEntry["state"], completed = false): string {
  if (state === "done") return t("chat.activity.plan.done");
  if (state === "doing") {
    return completed ? t("chat.activity.plan.stale") : t("chat.activity.plan.doing");
  }
  return t("chat.activity.plan.pending");
}

// The plan quick look's live source for one Run. The Chat owns the Run's
// projection and its Stop permission; the overlay only renders what this
// source reports. That keeps a stale or another Run's Stop out of the sheet.
export interface PlanPeekSource {
  // The plan the Run holds now. After the Run ends the source keeps only the
  // last plan it saw, so an open sheet does not empty itself; a plan the Run
  // explicitly cleared while it still works reads as empty.
  plan(): readonly PlanEntry[];
  // Whether this Run is still working. A finished Run's plan stays readable,
  // but its last doing entry is no longer in progress.
  active(): boolean;
  // True only while this Run is the Chat's current stoppable target.
  canStop(): boolean;
  stop(): void;
  stopping(): boolean;
}
