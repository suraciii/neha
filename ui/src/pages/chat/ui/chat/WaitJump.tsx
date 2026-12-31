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

interface WaitJumpButtonProps {
  summary: WaitJumpSummary;
  compact?: boolean;
  bar?: boolean;
  onJump: () => void;
  class?: string;
}

// The one jump-to-wait control: a warm-orange semantic capsule whose icon and
// copy name the L1 request it finds. The compact form (1:1 Chat) keeps the
// whole action in its accessible name and hover/focus tip.
export function WaitJumpButton(props: WaitJumpButtonProps) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const label = () => waitJumpLabel(props.summary);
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
        aria-label={
          props.compact ? label() : props.bar ? `${label()} ${t("group.waiting.jump")}` : undefined
        }
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onJump}
      >
        <Icon name={waitJumpIcon(props.summary)} size="sm" />
        {props.compact ? (
          <span class="sr-only">{label()}</span>
        ) : (
          <span class="wait-jump__label">{label()}</span>
        )}
        {props.bar ? (
          <span class="wait-jump__action">
            {t("group.waiting.jump")}
            <Icon name="chevron-right" size="sm" />
          </span>
        ) : null}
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
