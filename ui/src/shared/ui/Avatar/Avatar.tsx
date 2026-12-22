import "./Avatar.css";

// The signed-in User's letter tile. A Bot has a picture of its own, drawn from
// its name by BotAvatar; this component is the account's fallback face.
interface AvatarProps {
  name: string;
  small?: boolean;
  class?: string;
}

export default function Avatar(props: AvatarProps) {
  const initials = () =>
    props.name
      .trim()
      .split(/\s+/)
      .slice(0, 2)
      .map((part) => part[0]?.toUpperCase() ?? "")
      .join("");

  return (
    <span
      class={["avatar", props.small ? "avatar--sm" : "", props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
      aria-hidden="true"
    >
      {initials()}
    </span>
  );
}
