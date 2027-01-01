import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, createUniqueId } from "solid-js";

import { dataAttrs } from "@/shared/lib/interaction";
import Icon from "@/shared/ui/Icon";
import "./Disclosure.css";

export interface DisclosureProps {
  /** Plain heading text for the trigger. */
  title?: string;
  /** Rich trigger content; takes precedence over `title`. */
  summary?: JSX.Element;
  /** Accessible name for the trigger when the rich summary is not self-describing. */
  summaryLabel?: string;
  /** Extra class for the trigger `<summary>`, for caller-owned row styling. */
  summaryClass?: string;
  /** Id of the region the trigger controls when the caller renders that region outside the fold. */
  controls?: string;
  /** Controlled open state; when set, the parent owns the toggle. */
  open?: boolean;
  /** Initial open state for an uncontrolled disclosure. */
  defaultOpen?: boolean;
  onToggle?: (open: boolean) => void;
  id?: string;
  class?: string;
  children?: JSX.Element;
  [key: `data-${string}`]: string | boolean | undefined;
}

// One fold for the client: a native <details> whose summary is the trigger, so
// the content keeps its semantic relationship while the native marker is
// removed, the chevron rotates, and a press, Enter, or Space all toggle the
// same state. The open attribute is driven by Solid so controlled and
// uncontrolled callers behave identically.
export default function Disclosure(props: DisclosureProps) {
  const generatedId = createUniqueId();
  const rootId = () => props.id ?? generatedId;
  const contentId = () => `${rootId()}-content`;
  // A writable memo: the disclosure follows its default until the reader
  // toggles it, and a changed default resets it.
  const [innerOpen, setInnerOpen] = createSignal(() => props.defaultOpen ?? false);
  const isOpen = () => props.open ?? innerOpen();
  let details: HTMLDetailsElement | undefined;

  createEffect(
    () => isOpen(),
    (open) => {
      if (details) details.open = open;
    },
  );

  function toggle(): void {
    const next = !isOpen();
    if (props.open === undefined) setInnerOpen(next);
    props.onToggle?.(next);
  }

  return (
    <details
      {...dataAttrs(props)}
      ref={(element) => {
        details = element;
      }}
      id={rootId()}
      class={["disclosure", props.class ?? ""].filter(Boolean).join(" ")}
    >
      {/* biome-ignore lint/a11y/noStaticElementInteractions: <summary> is the native disclosure control of its <details>. */}
      {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: <summary> conveys the expanded state of its <details>. */}
      <summary
        class={["disclosure__trigger", props.summaryClass ?? ""].filter(Boolean).join(" ")}
        aria-label={props.summaryLabel}
        aria-expanded={isOpen() ? "true" : "false"}
        aria-controls={props.controls ?? contentId()}
        onClick={(event) => {
          event.preventDefault();
          toggle();
        }}
        onKeyDown={(event) => {
          if (event.key !== "Enter" && event.key !== " ") return;
          event.preventDefault();
          toggle();
        }}
      >
        <span class="disclosure__summary">{props.summary ?? props.title}</span>
        <Icon name="chevron-down" size="sm" class="disclosure__chevron" />
      </summary>
      <div class="disclosure__content" id={contentId()}>
        {props.children}
      </div>
    </details>
  );
}
