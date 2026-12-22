import { Show } from "solid-js";
import "./Brand.css";

interface BrandProps {
  compact?: boolean;
  /** Shows only the wordmark when a larger hero mark already sits on the stage. */
  wordmarkOnly?: boolean;
  /** A standalone entry makes the mark the way back to its home page. */
  href?: string;
  class?: string;
}

function BrandContents(props: BrandProps) {
  return (
    <>
      <Show when={!props.wordmarkOnly}>
        <span class="brand__mark" aria-hidden="true">
          <img src="/icons/neha-mark.png" alt="" width="30" height="30" decoding="async" />
        </span>
      </Show>
      <Show when={!props.compact}>
        <span class="brand__word" aria-hidden="true">
          <svg viewBox="0 0 242 80" aria-hidden="true">
            <g
              fill="none"
              stroke="currentColor"
              stroke-width="14.5"
              stroke-linecap="round"
              stroke-linejoin="round"
            >
              <path d="M10 69V28M10 47C10 19 48 18 48 46V69" />
              <path d="M69 49L108 46C106 19 66 20 66 49C66 69 89 77 105 64" />
              <path d="M127 69V10M127 48C127 20 165 19 165 46V69" />
              <path d="M229 28V69M229 48C229 19 184 19 184 48C184 78 229 77 229 48Z" />
            </g>
          </svg>
        </span>
      </Show>
    </>
  );
}

export default function Brand(props: BrandProps) {
  const className = () =>
    ["brand", props.compact ? "brand--compact" : "", props.class ?? ""].filter(Boolean).join(" ");
  return (
    <Show
      when={props.href}
      fallback={
        <span class={className()} role="img" aria-label="Neha">
          <BrandContents compact={props.compact} wordmarkOnly={props.wordmarkOnly} />
        </span>
      }
    >
      {(href) => (
        <a class={className()} href={href()} aria-label="Neha">
          <BrandContents compact={props.compact} wordmarkOnly={props.wordmarkOnly} />
        </a>
      )}
    </Show>
  );
}
