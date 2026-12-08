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

// A Group's member pictures are one fixed composite tile, the size of the Bot
// picture beside them, so a Group row scans on the same axis as a Bot row. Three
// or more members fill a 2x2 mosaic (the third of three centres on its own row),
// two sit as a compact pair whose 2px cutout ring keeps them apart, one member
// fills the tile, and an empty Group keeps one placeholder of the same size. The
// box never grows with the Group, and a User's tile carries one initial rather
// than two, so no letter collides with its neighbour and the Group's name keeps
// the row's room.
export default function MemberPictures(props: MemberPicturesProps) {
  // At most four pictures. A larger Group shows its first four: the row names
  // the Group, and the members sheet lists the rest.
  const shown = () => props.group.members.slice(0, 4);
  const layout = () => {
    const count = props.group.members.length;
    if (count === 0) return "empty";
    if (count === 1) return "single";
    if (count === 2) return "pair";
    if (count === 3) return "trio";
    return "tiles";
  };
  // A tile is small enough for one initial; the account Avatar's two letters
  // belong to its own full-size faces.
  const initialOf = (id: string) => {
    const name = props.users.find((known) => known.id === id)?.display_name.trim();
    return name === undefined || name === "" ? "User" : (name.split(/\s+/)[0] ?? "User");
  };
  const botOf = (id: string) => props.bots.find((known) => known.id === id);

  return (
    <span
      class={`member-pictures member-pictures--${props.size ?? "md"} member-pictures--${layout()}`}
      aria-hidden="true"
    >
      <Show when={layout() === "empty"}>
        <Avatar name={props.group.name} />
      </Show>
      <For each={shown()}>
        {(member) => (
          <Show
            when={member.member.kind === "bot" && botOf(member.member.id)}
            keyed
            fallback={<Avatar name={initialOf(member.member.id)} />}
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
    </span>
  );
}
