import { For } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { BotPicture } from "@/shared/api";
import Icon from "@/shared/ui/Icon";
import { InlineEntityText } from "@/shared/ui/Markdown";
import { isMentionBoundaryAfter, isMentionBoundaryBefore } from "./groupMentions";
import "./GroupMentionText.css";

// A display name the wire verified for a Group Message's addressed Bot
// (`message.mentions` resolved through the view's identity), never a name read
// out of the Message text itself.
export interface GroupMentionBot {
  name: string;
  picture?: BotPicture | null;
}

export interface GroupMentionTextProps {
  text: string;
  bots: readonly GroupMentionBot[];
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
  | { kind: "all"; token: string };

interface Candidate {
  token: string;
  bot?: GroupMentionBot;
}

// The Message's literal text split around the exact `@name` tokens the wire
// verified. Longer names win at a position so `@Ada Lovelace` is one chip
// instead of `@Ada` beside plain text.
function mentionParts(
  text: string,
  bots: readonly GroupMentionBot[],
  allBots: boolean,
): MentionPart[] {
  const candidates: Candidate[] = [];
  const names = new Set<string>();
  for (const bot of bots) {
    if (bot.name === "" || names.has(bot.name)) continue;
    names.add(bot.name);
    candidates.push({ token: `@${bot.name}`, bot });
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
    const match = isMentionBoundaryBefore(text, at)
      ? candidates.find(
          (candidate) =>
            text.startsWith(candidate.token, at) &&
            isMentionBoundaryAfter(text, at + candidate.token.length),
        )
      : undefined;
    if (match === undefined) {
      search = at + 1;
      continue;
    }
    if (at > cursor) parts.push({ kind: "text", value: text.slice(cursor, at) });
    parts.push(
      match.bot === undefined
        ? { kind: "all", token: match.token }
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
  const parts = () => mentionParts(props.text, props.bots, props.allBots === true);
  return (
    <For each={parts()}>
      {(part) => {
        if (part.kind === "text") {
          return props.linkify === true ? <InlineEntityText text={part.value} /> : part.value;
        }
        if (part.kind === "all") {
          return (
            <span class="group-mention-chip group-mention-chip--all">
              <Icon name="at" size="sm" />
              <span class="group-mention-chip__name">{part.token}</span>
            </span>
          );
        }
        return (
          <span class="group-mention-chip">
            <BotAvatar name={part.name} picture={part.picture} size="sm" />
            <span class="group-mention-chip__name">{part.token}</span>
          </span>
        );
      }}
    </For>
  );
}
