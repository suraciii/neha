import Badge, { type BadgeTone } from "@/shared/ui/Badge";
import "./StatePill.css";

// A standalone status in the shared Badge shape with one dot. Connected spends
// the success ink, attention its soft fill and edge, failed danger, idle the
// quiet ink, and running pulses its dot while work is in flight.
export type PillState = "connected" | "attention" | "failed" | "idle" | "running";

const TONE_BY_STATE: Record<PillState, BadgeTone> = {
  connected: "neutral",
  attention: "warning",
  failed: "danger",
  idle: "neutral",
  running: "neutral",
};

export default function StatePill(props: { state: PillState; label: string; class?: string }) {
  return (
    <Badge
      dot
      pulse={props.state === "running"}
      tone={TONE_BY_STATE[props.state]}
      class={["state-pill", `state-pill--${props.state}`, props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
    >
      {props.label}
    </Badge>
  );
}
