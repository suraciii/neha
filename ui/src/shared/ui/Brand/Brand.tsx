interface BrandProps {
  compact?: boolean;
  /** A standalone entry makes the mark the way back to its home page. */
  href?: string;
}

export default function Brand(props: BrandProps) {
  const contents = (
    <>
      <span class="brand__mark" aria-hidden="true">
        <svg viewBox="0 0 32 32" aria-hidden="true">
          <path d="M16 4.5 27 16 16 27.5 5 16Z" />
          <path d="M16 11.4 20.6 16 16 20.6 11.4 16Z" />
        </svg>
      </span>
      {!props.compact && <span class="brand__word">Neha</span>}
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
