import "./Icon.css";

export type IconName =
  | "search"
  | "plus"
  | "minus"
  | "x"
  | "check"
  | "chevron-down"
  | "chevron-up"
  | "chevron-right"
  | "chevron-left"
  | "arrow-right"
  | "arrow-left"
  | "arrow-up"
  | "arrow-down"
  | "arrow-up-right"
  | "more"
  | "message"
  | "users"
  | "columns"
  | "bell"
  | "settings"
  | "monitor"
  | "contrast"
  | "sun"
  | "moon"
  | "cpu"
  | "shield"
  | "key"
  | "lock"
  | "eye"
  | "eye-off"
  | "clock"
  | "calendar"
  | "repeat"
  | "play"
  | "pause"
  | "stop"
  | "send"
  | "paperclip"
  | "at"
  | "terminal"
  | "file"
  | "image"
  | "chart"
  | "presentation"
  | "folder"
  | "link"
  | "external"
  | "copy"
  | "clipboard"
  | "qr"
  | "filter"
  | "trash"
  | "edit"
  | "download"
  | "globe"
  | "wifi"
  | "wifi-off"
  | "alert"
  | "info"
  | "book"
  | "server"
  | "branch"
  | "pointer"
  | "trackpad"
  | "scroll"
  | "keyboard"
  | "flag"
  | "tag"
  | "pin"
  | "grid"
  | "expand"
  | "collapse"
  | "inbox"
  | "quote"
  | "share"
  | "cloud"
  | "dot"
  | "wrench"
  | "sparkles"
  | "gear"
  | "star";

interface IconProps {
  name: IconName;
  size?: "sm" | "md" | "lg";
  class?: string;
}

export default function Icon(props: IconProps) {
  return (
    <svg
      class={`icon ${props.size ? `icon--${props.size}` : ""} ${props.class ?? ""}`}
      aria-hidden="true"
    >
      <use href={`/sprite.svg#i-${props.name}`} />
    </svg>
  );
}
