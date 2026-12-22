import type { JSX } from "@solidjs/web";
import { children, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { selectElementText } from "@/shared/lib/interaction";
import CopyButton, { type CopyResult } from "@/shared/ui/CopyButton";
import "./CopyableValue.css";

export interface CopyableValueProps {
  /** Text copied to the clipboard. */
  value: string;
  /** Optional link destination: renders an interactive anchor instead of a selectable code stop. */
  href?: string;
  /** Optional custom visual content; defaults to `value`. */
  children?: JSX.Element;
  /** Render the value in monospace (default true). */
  mono?: boolean;
  /** Accessible copy label (defaults to shared copy text). */
  copyLabel?: string;
  copiedLabel?: string;
  failedLabel?: string;
  disabled?: boolean;
  class?: string;
  valueClass?: string;
  onResult?: (outcome: CopyResult) => void;
}

// One single-row copyable URL, token, address, or path: keyboard-focusable with
// Enter/Space selection fallback (or a direct external link when `href` is set),
// paired with the shared CopyButton.
export default function CopyableValue(props: CopyableValueProps) {
  let valueElement: HTMLElement | undefined;
  const resolvedChildren = children(() => props.children);
  const hasChildren = () => resolvedChildren.toArray().length > 0;
  const valueClass = () =>
    [
      "copyable-value__text",
      props.mono === false ? "copyable-value__text--sans" : "",
      props.href ? "copyable-value__link" : "",
      props.valueClass ?? "",
    ]
      .filter(Boolean)
      .join(" ");

  function selectValue(): void {
    if (valueElement) selectElementText(valueElement);
  }

  return (
    <div class={["copyable-value", props.class ?? ""].filter(Boolean).join(" ")}>
      <Show
        when={props.href}
        fallback={
          <code
            ref={valueElement}
            // biome-ignore lint/a11y/noNoninteractiveTabindex: keyboard users can focus and select the value when clipboard access is unavailable.
            tabindex={0}
            class={valueClass()}
            onClick={selectValue}
            onKeyDown={(event) => {
              if (event.key !== "Enter" && event.key !== " ") return;
              event.preventDefault();
              selectValue();
            }}
          >
            {hasChildren() ? resolvedChildren() : props.value}
          </code>
        }
      >
        {(href) => (
          <a
            ref={(element) => {
              valueElement = element;
            }}
            href={href()}
            target="_blank"
            rel="noopener noreferrer"
            class={valueClass()}
          >
            {hasChildren() ? resolvedChildren() : props.value}
          </a>
        )}
      </Show>
      <CopyButton
        value={props.value}
        label={props.copyLabel ?? t("common.copy")}
        copiedLabel={props.copiedLabel ?? t("common.copied")}
        failedLabel={props.failedLabel ?? t("common.copyFailed")}
        disabled={props.disabled}
        class="copyable-value__action"
        fallbackElement={() => valueElement}
        onResult={props.onResult}
      />
    </div>
  );
}
