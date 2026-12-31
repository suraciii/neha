import { createSignal } from "solid-js";
import type { BotActiveRunsResult } from "@/shared/api";
import Icon from "@/shared/ui/Icon";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import { countParts, countsLabel } from "../../model/activeWork";
import "./ActiveWork.css";

// The shared count meter: orange waiting dot, green running dot, and quiet
// clock for queued work. The visible numbers carry the state; the shared
// tooltip and aria-label spell the same counts out for assistive readers.
export default function ActiveCounts(props: {
  data: BotActiveRunsResult | null;
  header?: boolean;
  offline?: boolean;
  focusable?: boolean;
  class?: string;
}) {
  const [anchor, setAnchor] = createSignal<HTMLSpanElement>();
  const label = () => countsLabel(props.data, props.offline === true);
  const parts = () => countParts(props.data, props.header === true);
  const tip = useTooltip({
    content: label,
    anchor,
    disabled: () => parts().length === 0,
    describe: () => false,
  });
  return (
    <>
      <span
        ref={setAnchor}
        class={`active-counts${props.offline === true ? " active-counts--paused" : ""}${props.class ? ` ${props.class}` : ""}`}
        role="img"
        aria-label={label()}
        tabindex={props.focusable === true ? 0 : undefined}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
      >
        {parts().map((part) => (
          <span class={`active-counts__part active-counts__part--${part.kind}`}>
            {part.kind === "queued" ? (
              <Icon name="clock" size="sm" />
            ) : (
              <span class={`active-mark active-mark--${part.kind}`} aria-hidden="true" />
            )}
            <span class="active-counts__value">{part.value}</span>
          </span>
        ))}
      </span>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={label()}
        onClose={tip.hide}
      />
    </>
  );
}
