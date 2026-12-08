import { type Accessor, Show } from "solid-js";
import { t } from "@/shared/i18n";
import type { PackageConnection, ServerConnection } from "../model/selectors";

export type ConnectionState = ServerConnection | PackageConnection;

// The same three User-facing connection states appear in directory rows,
// installed rows, the connection section, and the add flow.
export default function ConnectionMark(props: { state: Accessor<ConnectionState> }) {
  const label = () => {
    switch (props.state()) {
      case "connected":
        return t("plugins.connection.connected");
      case "auth_required":
        return t("plugins.connection.authRequired");
      case "failed":
      case "unreachable":
        return t("plugins.connection.failed");
      default:
        return t("plugins.connection.notConnected");
    }
  };
  const tone = () => {
    switch (props.state()) {
      case "connected":
        return "done";
      case "auth_required":
        return "attention";
      case "failed":
      case "unreachable":
        return "failed";
      default:
        return "idle";
    }
  };
  return (
    <Show when={props.state() !== "none"}>
      <span class={`state state--${tone()}`} data-connection-state={props.state()}>
        <span class="dot" />
        {label()}
      </span>
    </Show>
  );
}
