// What a refused Board command says in the reader's words. The Space's Board
// refusals carry the distinction the caller needs — archived, a lost Canvas
// revision, a sharing rule — while `messageFor` deliberately flattens an invalid
// argument into one generic sentence.

import { ProtocolError } from "@/shared/api";
import { ApiError } from "@/shared/http";
import { t } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";

function refusal(reason: unknown): { code: string; message: string } | null {
  if (reason === null || typeof reason !== "object") return null;
  if (!(reason instanceof ApiError) && !(reason instanceof ProtocolError)) return null;
  return { code: reason.code, message: reason.message };
}

/** The current revision a refused Canvas save names, when it names one. */
export function canvasRevision(reason: unknown): number | null {
  const said = refusal(reason);
  if (said === null) return null;
  const match = /revision (\d+)/.exec(said.message);
  return match ? Number(match[1]) : null;
}

/** Whether a refusal is a lost Canvas revision race. */
export function isCanvasConflict(reason: unknown): boolean {
  return canvasRevision(reason) !== null;
}

/** One Board command refusal, in words the reader can act on. */
export function boardCommandError(reason: unknown): string {
  const said = refusal(reason);
  if (said === null) return messageFor(reason);
  const message = said.message.toLowerCase();
  if (said.code === "conflict") {
    if (message.includes("archived")) return t("boards.error.archived");
    if (message.includes("revision is exhausted")) return t("boards.error.revisionExhausted");
    if (message.includes("revision")) return t("boards.error.canvasConflict");
    return t("boards.error.invalid");
  }
  if (said.code === "forbidden") return t("boards.error.forbidden");
  if (said.code === "not_found") return t("boards.error.notFound");
  if (said.code === "invalid_argument") {
    if (message.includes("personal model")) return t("boards.error.personalModel");
    if (message.includes("revision is exhausted")) return t("boards.error.revisionExhausted");
    if (message.includes("no such board user")) return t("boards.error.user");
    if (message.includes("cannot post") || message.includes("cannot use")) {
      return t("boards.error.grant");
    }
    return t("boards.error.invalid");
  }
  return messageFor(reason);
}
