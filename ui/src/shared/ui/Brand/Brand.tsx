interface BrandProps {
  compact?: boolean;
  /** Shows only the wordmark when a larger hero mark already sits on the stage. */
  wordmarkOnly?: boolean;
  /** A standalone entry makes the mark the way back to its home page. */
  href?: string;
}

export default function Brand(props: BrandProps) {
  const contents = (
    <>
      {!props.wordmarkOnly && (
        <span class="brand__mark" aria-hidden="true">
          <img src="/icons/neha-mark.png" alt="" width="30" height="30" decoding="async" />
        </span>
      )}
      {!props.compact && (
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
      )}
    </>
  );
  const className = `brand ${props.compact ? "brand--compact" : ""}`;
  return props.href ? (
    <a class={className} href={props.href} aria-label="Neha">
      {contents}
    </a>
  ) : (
    <span class={className} role="img" aria-label="Neha">
      {contents}
    </span>
  );
}
