import type { Account, Bot, Chat, Group, Message, User } from "@/shared/api";
import { t } from "@/shared/i18n";

// The names a Chat renders for its members, read from a flat live source so
// the header, stream, and composer can share one identity projection.
export interface ChatIdentityProps {
  account: Account;
  bot: Bot | null;
  chat?: Chat | null;
  group?: Group | null;
  bots?: Bot[];
  users: User[];
}

// The names a Chat renders for its members. A Group Message resolves its author
// from that Message, including the deleted-name marker, rather than from the
// one Bot a Chat header names.
export function createChatIdentity(props: ChatIdentityProps) {
  const botOf = (id: string) => props.bots?.find((known) => known.id === id) ?? null;
  const botNameOf = (id: string) => {
    const known = botOf(id);
    if (known) return known.name;
    const chat = props.chat;
    if (chat && id === chat.bot && chat.bot_name) return chat.bot_name;
    const deleted = props.group?.deleted_bots?.find((bot) => bot.bot === id);
    return deleted ? t("group.botDeleted", { name: deleted.name }) : t("group.member");
  };
  const userNameOf = (id: string) =>
    id === props.account.id
      ? props.account.display_name
      : (props.users.find((known) => known.id === id)?.display_name ?? t("group.member"));
  const authorName = (message: Message) =>
    message.author.kind === "bot"
      ? props.bot?.id === message.author.id
        ? props.bot.name
        : botNameOf(message.author.id)
      : userNameOf(message.author.id);
  const groupMembers = (): { kind: "user" | "bot"; id: string; name: string }[] =>
    props.group?.members.flatMap<{ kind: "user" | "bot"; id: string; name: string }>((known) => {
      if (known.member.kind === "bot") {
        const bot = botOf(known.member.id);
        return bot ? [{ kind: "bot" as const, id: bot.id, name: bot.name }] : [];
      }
      return [
        {
          kind: "user" as const,
          id: known.member.id,
          name: userNameOf(known.member.id),
        },
      ];
    }) ?? [];

  return { botOf, botNameOf, userNameOf, authorName, groupMembers };
}

export type ChatIdentity = ReturnType<typeof createChatIdentity>;
