import type { JSX } from "@solidjs/web";
import { children, createSignal, Show } from "solid-js";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import "./DetailRow.css";

// One hairline-separated line: a label (and optional note) on the left, the
// value or control end-aligned on the right. A details surface is a list of
// these, never a stack of cards. A row given an `href` becomes one link surface.
// A link's `title` is the destination shown by the shared tooltip, never a
// native browser tooltip.
export default function DetailRow(props: {
  label: string;
  note?: JSX.Element;
  labelId?: string;
  class?: string;
  href?: string;
  target?: string;
  rel?: string;
  title?: string;
  children?: JSX.Element;
  /** Optional full-width feedback row below the label and value columns. */
  feedback?: JSX.Element;
}) {
  const value = children(() => props.children);
  const hasValue = () => value.toArray().length > 0;
  const note = children(() => props.note);
  const hasNote = () => note.toArray().length > 0;
  const feedback = children(() => props.feedback);
  const hasFeedback = () => feedback.toArray().length > 0;
  const className = () =>
    ["detail-row", props.href ? "detail-row--link" : "", props.class ?? ""]
      .filter(Boolean)
      .join(" ");
  const [linkAnchor, setLinkAnchor] = createSignal<HTMLAnchorElement>();
  const tooltip = () => (props.href ? props.title : undefined);
  const tip = useTooltip({
    content: tooltip,
    anchor: linkAnchor,
    describe: () => true,
    keyboardFocusOnly: true,
  });
  const content = () => (
    <>
      <div class="detail-row__head">
        <span class="detail-row__label" id={props.labelId}>
          {props.label}
        </span>
        <Show when={hasNote()}>
          <span class="detail-row__note">{note()}</span>
        </Show>
      </div>
      <Show when={hasValue()}>
        <div class="detail-row__value">{value()}</div>
      </Show>
      <Show when={hasFeedback()}>
        <div class="detail-row__feedback">{feedback()}</div>
      </Show>
    </>
  );

  return (
    <>
      <Show when={props.href} fallback={<div class={className()}>{content()}</div>}>
        {(href) => (
          <a
            ref={setLinkAnchor}
            class={className()}
            href={href()}
            target={props.target}
            rel={props.rel}
            onMouseEnter={tip.onMouseEnter}
            onMouseLeave={tip.onMouseLeave}
            onPointerDown={tip.onPointerDown}
            onFocus={tip.onFocusIn}
            onBlur={tip.onFocusOut}
          >
            {content()}
          </a>
        )}
      </Show>
      <TooltipPopover
        anchor={linkAnchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={tooltip()}
        onClose={tip.hide}
      />
    </>
  );
}
