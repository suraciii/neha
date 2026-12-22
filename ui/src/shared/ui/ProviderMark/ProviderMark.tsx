import { For, Show } from "solid-js";
import Icon, { type IconName } from "@/shared/ui/Icon";
import { resolveProviderIcon } from "./providerIcons";
import "./ProviderMark.css";

export interface ProviderMarkProps {
  name: string;
  /** Optional catalog vendor identifier (e.g. "openai", "anthropic", "moonshotai"). */
  vendor?: string | null;
  size?: "sm" | "md";
  /** Omit the soft background tile when nested inside an already-bordered card control. */
  bare?: boolean;
  /** The neutral mark for an unknown provider; an identity provider uses its shield. */
  fallback?: IconName;
  class?: string;
}

export default function ProviderMark(props: ProviderMarkProps) {
  const icon = () => resolveProviderIcon(props.vendor, props.name);
  const classes = () =>
    [
      "provider-mark",
      `provider-mark--${props.size ?? "md"}`,
      props.bare ? "provider-mark--bare" : "",
      props.class ?? "",
    ]
      .filter(Boolean)
      .join(" ");
  const fallback = () => props.fallback ?? "server";

  return (
    <span class={classes()} aria-hidden="true">
      <Show when={icon()} fallback={<Icon name={fallback()} size="sm" />}>
        {(spec) => (
          <svg
            class="provider-mark__svg"
            viewBox={spec().viewBox}
            fill="currentColor"
            aria-hidden="true"
          >
            <For each={spec().shapes}>
              {(shape) => (
                <path
                  d={shape.d}
                  fill={shape.fill}
                  stroke={shape.stroke}
                  stroke-width={shape.strokeWidth}
                  stroke-linecap={shape.strokeLinecap}
                  stroke-linejoin={shape.strokeLinejoin}
                  fill-rule={shape.fillRule}
                  clip-rule={shape.clipRule}
                />
              )}
            </For>
          </svg>
        )}
      </Show>
    </span>
  );
}
