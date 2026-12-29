import { spaceEndpoints } from "@/generated/endpoints";
import { saveChatExportAsInDesktop, spacePageBridge } from "@/shared/desktop";

export interface ConversationExportResult {
  ok: boolean;
  canceled?: boolean;
  saved?: boolean;
  path?: string;
  error?: string;
}

/**
 * Exports a Chat or readable Group as Markdown. Uses the desktop shell's native
 * Save As dialog when available; otherwise triggers a browser download.
 */
export async function exportConversation(
  chatId: string,
  fileName: string,
): Promise<ConversationExportResult> {
  if (typeof spacePageBridge()?.saveChatExportAs === "function") {
    const answer = await saveChatExportAsInDesktop(chatId, fileName);
    if (answer.canceled) return { ok: true, canceled: true };
    if (!answer.ok) {
      return { ok: false, error: answer.error };
    }
    return {
      ok: true,
      saved: true,
      ...(answer.path ? { path: answer.path } : {}),
    };
  }
  const link = document.createElement("a");
  link.href = spaceEndpoints.chatsByChatExport(chatId);
  link.download = fileName;
  document.body.appendChild(link);
  link.click();
  link.remove();
  return { ok: true };
}
