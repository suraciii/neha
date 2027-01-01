import { For } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { BotPicture } from "@/shared/api";
import Icon from "@/shared/ui/Icon";
import { InlineEntityText } from "@/shared/ui/Markdown";
import {
  isMentionBoundaryAfter,
  isMentionBoundaryBefore,
  isUserMentionBoundaryAfter,
  isUserMentionBoundaryBefore,
} from "./groupMentions";
import "./GroupMentionText.css";

// A display name the wire verified for a Group Message's addressed Bot
// (`message.mentions` resolved through the view's identity), never a name read
// out of the Message text itself.
export interface GroupMentionBot {
  name: string;
  picture?: BotPicture | null;
}

// A person the wire verified in `message.mentions`; their chip stays neutral
// ink so a human address never borrows the summon orange.
export interface GroupMentionUser {
  name: string;
}

export interface GroupMentionTextProps {
  text: string;
  bots: readonly GroupMentionBot[];
  users?: readonly GroupMentionUser[];
  // Only when the wire recorded `all_bots`, so a literal `@all` never becomes
  // a chip merely because the reader wrote it.
  allBots?: boolean;
  // Linkify the non-mention prose segments as inline entity text. Off for
  // banner callers that only want the verified mention chips.
  linkify?: boolean;
}

type MentionPart =
  | { kind: "text"; value: string }
  | { kind: "bot"; token: string; name: string; picture?: BotPicture | null }
  | { kind: "user"; token: string }
  | { kind: "all"; token: string };

interface Candidate {
  token: string;
  bot?: GroupMentionBot;
  user?: boolean;
}

// The Message's literal text split around the exact `@name` tokens the wire
// verified. Longer names win at a position so `@Ada Lovelace` is one chip
// instead of `@Ada` beside plain text.
function mentionParts(
  text: string,
  bots: readonly GroupMentionBot[],
  users: readonly GroupMentionUser[],
  allBots: boolean,
): MentionPart[] {
  const candidates: Candidate[] = [];
  const names = new Set<string>();
  for (const bot of bots) {
    if (bot.name === "" || names.has(bot.name)) continue;
    names.add(bot.name);
    candidates.push({ token: `@${bot.name}`, bot });
  }
  for (const user of users) {
    if (user.name === "" || user.name === "all" || names.has(user.name)) continue;
    names.add(user.name);
    candidates.push({ token: `@${user.name}`, user: true });
  }
  if (allBots && !names.has("all")) candidates.push({ token: "@all" });
  if (candidates.length === 0) return [{ kind: "text", value: text }];
  candidates.sort((left, right) => right.token.length - left.token.length);

  const parts: MentionPart[] = [];
  let cursor = 0;
  let search = 0;
  while (search < text.length) {
    const at = text.indexOf("@", search);
    if (at < 0) break;
    const match = candidates.find((candidate) => {
      if (!text.startsWith(candidate.token, at)) return false;
      const end = at + candidate.token.length;
      if (candidate.user === true) {
        return isUserMentionBoundaryBefore(text, at) && isUserMentionBoundaryAfter(text, end);
      }
      return isMentionBoundaryBefore(text, at) && isMentionBoundaryAfter(text, end);
    });
    if (match === undefined) {
      search = at + 1;
      continue;
    }
    if (at > cursor) parts.push({ kind: "text", value: text.slice(cursor, at) });
    parts.push(
      match.bot === undefined
        ? match.user === true
          ? { kind: "user", token: match.token }
          : { kind: "all", token: match.token }
        : {
            kind: "bot",
            token: match.token,
            name: match.bot.name,
            picture: match.bot.picture,
          },
    );
    cursor = at + match.token.length;
    search = cursor;
  }
  if (cursor < text.length) parts.push({ kind: "text", value: text.slice(cursor) });
  return parts;
}

// Renders a Group User Message's text with its verified Bot mentions as
// inline chips. Every chip carries the literal `@name` it replaces, so the
// text stays whole for selection, copying, and reading by assistive tech.
export default function GroupMentionText(props: GroupMentionTextProps) {
  const parts = () =>
    mentionParts(props.text, props.bots, props.users ?? [], props.allBots === true);
  return (
    <For each={parts()}>
      {(part) => {
        if (part.kind === "text") {
          return props.linkify === true ? <InlineEntityText text={part.value} /> : part.value;
        }
        if (part.kind === "all") {
          return (
            <span class="group-mention-chip group-mention-chip--all" data-mention-kind="all">
              <Icon name="at" size="sm" />
              <span class="group-mention-chip__name">{part.token}</span>
            </span>
          );
        }
        if (part.kind === "user") {
          return (
            <span class="group-mention-chip group-mention-chip--user" data-mention-kind="user">
              <span class="group-mention-chip__name">{part.token}</span>
            </span>
          );
        }
        return (
          <span class="group-mention-chip" data-mention-kind="bot">
            <BotAvatar name={part.name} picture={part.picture} size="sm" />
            <span class="group-mention-chip__name">{part.token}</span>
          </span>
        );
      }}
    </For>
  );
}
