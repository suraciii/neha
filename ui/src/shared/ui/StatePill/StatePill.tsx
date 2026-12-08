// A standalone status in the Badge shape with one dot. Connected spends the
// success ink, attention its soft fill and edge, failed danger, idle the quiet
// ink; the shape stays 24px so a row of statuses lines up.
export type PillState = "connected" | "attention" | "failed" | "idle";

const LABEL: Record<PillState, string> = {
  connected: "Connected",
  attention: "Needs attention",
  failed: "Failed",
  idle: "Idle",
};

export default function StatePill(props: { state: PillState; label?: string; class?: string }) {
  return (
    <span
      class={["state-pill", `state-pill--${props.state}`, props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
    >
      <span class="state-pill__dot" aria-hidden="true" />
      {props.label ?? LABEL[props.state]}
    </span>
  );
}
