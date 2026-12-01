import { For, Show } from "solid-js";
import type { Bot, Group, User } from "@/shared/api";
import Avatar from "../Avatar";
import BotAvatar from "../BotAvatar";

interface MemberPicturesProps {
  group: Group;
  bots: Bot[];
  users: User[];
  size?: "sm" | "md";
}

// The Group's member pictures, in record order. The stack is bounded so a large
// Group never pushes the name or state out of the roster row.
export default function MemberPictures(props: MemberPicturesProps) {
  const shown = () => props.group.members.slice(0, 3);
  const remaining = () => Math.max(props.group.members.length - shown().length, 0);
  const userName = (id: string) =>
    props.users.find((known) => known.id === id)?.display_name ?? "User";
  const botOf = (id: string) => props.bots.find((known) => known.id === id);

  return (
    <span class={`member-pictures member-pictures--${props.size ?? "md"}`} aria-hidden="true">
      <For each={shown()}>
        {(member) => (
          <Show
            when={member.member.kind === "bot" && botOf(member.member.id)}
            keyed
            fallback={<Avatar name={userName(member.member.id)} small />}
          >
            {(bot) => (
              <BotAvatar
                name={bot.name}
                shape={bot.picture?.shape}
                colour={bot.picture?.colour}
                value={bot.picture?.value ?? undefined}
              />
            )}
          </Show>
        )}
      </For>
      <Show when={remaining() > 0}>
        <span class="member-pictures__more">+{remaining()}</span>
      </Show>
    </span>
  );
}
