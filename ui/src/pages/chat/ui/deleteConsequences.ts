import type { Bot, ChatStatus } from "@/shared/api";
import type { MessageKey } from "@/shared/i18n";

export interface DeleteConsequencesInput {
  bot: Bot;
  status: ChatStatus;
  computerName: string | null;
  nextPrimary: Bot | null;
}

export interface DeleteConsequence {
  key: MessageKey;
  values?: Record<string, string | number>;
}

// The fixed consequence comes first; each following line states one effect
// that applies to this Bot. The dialog owns focus and command delivery.
export function deleteConsequences(input: DeleteConsequencesInput): DeleteConsequence[] {
  const { bot, status, computerName, nextPrimary } = input;
  const lines: DeleteConsequence[] = [{ key: "bot.delete.confirm" }];
  if (bot.access.kind === "named") {
    lines.push({
      key:
        bot.access.users.length === 1
          ? "bot.delete.shared.named.one"
          : "bot.delete.shared.named.many",
      values: { count: bot.access.users.length },
    });
  } else if (bot.access.kind === "everyone") {
    lines.push({ key: "bot.delete.shared.everyone" });
  }
  if (status === "working" || status === "waiting") {
    lines.push({ key: "bot.delete.working" });
  }
  if (computerName !== null) {
    lines.push({ key: "bot.delete.files", values: { computer: computerName } });
  }
  if (bot.primary === true) {
    lines.push(
      nextPrimary === null
        ? { key: "bot.delete.primary.none" }
        : { key: "bot.delete.primary.next", values: { name: nextPrimary.name } },
    );
  }
  return lines;
}
