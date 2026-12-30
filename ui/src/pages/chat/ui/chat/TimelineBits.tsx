import type { JSX } from "@solidjs/web";
import { createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";

// Shared pieces of the conversation stream: the tooltip-backed return control
// the stream and its rows use, and the compaction boundary mark.
export function TimelineTooltipButton(props: {
  class: string;
  label: string;
  "data-chat-return"?: string;
  "data-chat-return-state"?: string;
  onClick: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
  children: JSX.Element;
}) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.label,
    anchor,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={setAnchor}
        class={props.class}
        type="button"
        data-chat-return={props["data-chat-return"]}
        data-chat-return-state={props["data-chat-return-state"]}
        aria-label={props.label}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClick}
      >
        {props.children}
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.label}
        onClose={tip.hide}
      />
    </>
  );
}

export function CompactionMarker(props: { summary: string | null }) {
  const summary = () => props.summary ?? "";
  const [expanded, setExpanded] = createSignal(false);
  return (
    <div class="chat__compaction">
      <Show
        when={summary() !== ""}
        fallback={
          <p class="chat__compacted chat__compacted--static" role="note">
            <span>{t("chat.compacted")}</span>
          </p>
        }
      >
        <button
          class="chat__compacted"
          type="button"
          aria-expanded={expanded() ? "true" : "false"}
          onClick={() => setExpanded((open) => !open)}
        >
          <span>{t("chat.compacted")}</span>
          <Icon name="chevron-down" size="sm" class="chat__compacted-chev" />
        </button>
      </Show>
      <Show when={expanded() && summary() !== ""}>
        <p class="chat__compacted-summary">{summary()}</p>
      </Show>
    </div>
  );
}
