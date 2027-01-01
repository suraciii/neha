import { createSignal } from "solid-js";
import { t } from "@/shared/i18n";
import { WAITING_KIND_KEYS, type WaitingKind } from "@/shared/lib/domain";
import Icon, { type IconName } from "@/shared/ui/Icon";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import "./WaitJump.css";

export interface WaitJumpSummary {
  total: number;
  offscreen: number;
  kind: WaitingKind;
}

export const WAITING_ICONS: Record<WaitingKind, IconName> = {
  question: "message",
  approval: "shield",
  credential: "key",
  control_request: "monitor",
};

export function waitJumpIcon(summary: WaitJumpSummary): IconName {
  return summary.total === 1 && summary.offscreen === 1 ? WAITING_ICONS[summary.kind] : "inbox";
}

export function waitJumpLabel(summary: WaitJumpSummary): string {
  if (summary.total === 1 && summary.offscreen === 1) {
    return t(WAITING_KIND_KEYS[summary.kind]);
  }
  if (summary.offscreen >= summary.total) {
    return t("group.waiting.many", { count: summary.total });
  }
  return t("group.waiting.more", { count: summary.offscreen });
}

export function waitJumpBarLabel(summary: WaitJumpSummary): string {
  return t("group.waiting.more", { count: summary.offscreen });
}

interface WaitJumpButtonProps {
  summary: WaitJumpSummary;
  compact?: boolean;
  bar?: boolean;
  onJump: () => void;
  class?: string;
}

// The one jump-to-wait control. The off-screen bar is a frameless ink link
// with a trailing chevron; the compact 1:1 Chat form keeps its semantic icon
// and puts the whole action in its accessible name and hover/focus tip.
export function WaitJumpButton(props: WaitJumpButtonProps) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const label = () => waitJumpLabel(props.summary);
  const barLabel = () => waitJumpBarLabel(props.summary);
  const tip = useTooltip({
    content: label,
    anchor,
    describe: () => false,
    disabled: () => props.compact !== true,
  });
  const classes = () =>
    [
      "wait-jump",
      props.compact ? "wait-jump--compact" : "",
      props.bar ? "wait-jump--bar" : "",
      props.class ?? "",
    ]
      .filter((part) => part !== "")
      .join(" ");
  return (
    <>
      <button
        ref={setAnchor}
        type="button"
        class={classes()}
        aria-label={props.compact ? label() : undefined}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onJump}
      >
        {props.compact ? (
          <>
            <Icon name={waitJumpIcon(props.summary)} size="sm" />
            <span class="sr-only">{label()}</span>
          </>
        ) : (
          <>
            <span class="wait-jump__label">{barLabel()}</span>
            <Icon name="chevron-right" size="sm" />
          </>
        )}
      </button>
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
