import { type Accessor, Show } from "solid-js";
import { t } from "@/shared/i18n";
import StatePill, { type PillState } from "@/shared/ui/StatePill";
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
  const pillState = (): PillState => {
    switch (props.state()) {
      case "connected":
        return "connected";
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
      <span data-connection-state={props.state()}>
        <StatePill state={pillState()} label={label()} />
      </span>
    </Show>
  );
}
