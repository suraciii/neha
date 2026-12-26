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
  | "bell-off"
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
  | "mic"
  | "mic-off"
  | "terminal"
  | "coding"
  | "swap"
  | "source"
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
  | "star"
  | "layers"
  | "kanban"
  | "tasks"
  | "routine"
  | "extension"
  | "voice"
  | "volume"
  | "volume-off"
  | "phone-off"
  | "channel-weixin"
  | "channel-telegram"
  | "credit-card"
  | "platform-apple"
  | "platform-windows"
  | "platform-android"
  | "smartphone"
  | "share-ios"
  | "app-download";

export type IconSize = "xs" | "sm" | "md" | "lg";

interface IconProps {
  name: IconName;
  size?: IconSize;
  class?: string;
}

const SPRITE_URL = typeof __NEHA_SPRITE_URL__ === "string" ? __NEHA_SPRITE_URL__ : "/sprite.svg";

function iconClass(props: IconProps): string {
  return [
    "icon",
    props.size === "xs" ? "icon--xs" : "",
    props.size === "sm" ? "icon--sm" : "",
    props.size === "md" ? "icon--md" : "",
    props.size === "lg" ? "icon--lg" : "",
    props.class ?? "",
  ]
    .filter(Boolean)
    .join(" ");
}

export default function Icon(props: IconProps) {
  return (
    <svg class={iconClass(props)} aria-hidden="true">
      <use href={`${SPRITE_URL}#i-${props.name}`} />
    </svg>
  );
}
