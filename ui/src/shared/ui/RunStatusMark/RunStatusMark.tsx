import { Match, Switch } from "solid-js";
import Icon from "@/shared/ui/Icon";
import Spinner from "@/shared/ui/Spinner";
import "./RunStatusMark.css";

// How a Run, one of its actions, or a background process stands, as one shape.
// A moving ring while it works, a check when it finished, an alert when it
// failed or timed out, a pause while it waits, a clock while it queues, a
// square when it was cancelled, and a quiet dot when the record does not say.
// The shape never carries the meaning alone: every surface writes the status
// word beside it.
export type RunMarkStatus =
  "queued" | "running" | "waiting" | "succeeded" | "failed" | "cancelled" | "timed_out" | "unknown";

export default function RunStatusMark(props: {
  status: RunMarkStatus;
  class?: string;
  paused?: boolean;
}) {
  return (
    <span
      class={["run-status-mark", `run-status-mark--${props.status}`, props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
      data-status={props.status}
      aria-hidden="true"
    >
      <Switch>
        <Match when={props.status === "running"}>
          <Spinner size="sm" paused={props.paused} />
        </Match>
        <Match when={props.status === "waiting"}>
          <Icon name="pause" size="sm" />
        </Match>
        <Match when={props.status === "queued"}>
          <Icon name="clock" size="sm" />
        </Match>
        <Match when={props.status === "succeeded"}>
          <Icon name="check" size="sm" />
        </Match>
        <Match when={props.status === "failed" || props.status === "timed_out"}>
          <Icon name="alert" size="sm" />
        </Match>
        <Match when={props.status === "cancelled"}>
          <Icon name="stop" size="sm" />
        </Match>
        <Match when={props.status === "unknown"}>
          <Icon name="dot" size="sm" />
        </Match>
      </Switch>
    </span>
  );
}
