import type { JSX } from "@solidjs/web";
import { createSignal, createUniqueId, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { createCopyFeedback, selectElementText } from "@/shared/lib/interaction";
import IconButton from "../IconButton";

export interface VisualFrameProps {
  kind: "mermaid" | "vega-lite";
  title: string;
  code: string;
  ref?: (el: HTMLDivElement) => void;
  children: JSX.Element;
}

/**
 * Shared chrome for inline Mermaid diagrams and Vega-Lite charts:
 * hairline frame, calm title, Source/Visual toggle, and copy feedback.
 * Keeps the visual stage mounted while viewing source so switching back is instant.
 */
export default function VisualFrame(props: VisualFrameProps) {
  const [showSource, setShowSource] = createSignal(false);
  const titleId = createUniqueId();
  let codeRef: HTMLElement | undefined;

  const copyFeedback = createCopyFeedback({
    fallbackElement: () => codeRef,
    onResult: (outcome) => {
      if (outcome === "failed") {
        setShowSource(true);
        queueMicrotask(() => selectElementText(codeRef));
      }
    },
  });

  const copyLabel = () =>
    copyFeedback.state() === "copied"
      ? t("chat.markdown.copied")
      : copyFeedback.state() === "failed"
        ? t("chat.markdown.copyFailed")
        : t("chat.markdown.copyCode");

  const toggleLabel = () =>
    showSource() ? t("chat.markdown.showVisual") : t("chat.markdown.showSource");

  return (
    <div class="md-visual" data-visual={props.kind} ref={props.ref}>
      <div class="md-visual__head">
        <span class="md-visual__title" id={titleId}>
          {props.title}
        </span>
        <div class="md-visual__actions">
          <IconButton
            class="md-visual__toggle"
            size="xs"
            icon={showSource() ? "chart" : "terminal"}
            label={toggleLabel()}
            ariaPressed={showSource()}
            onClick={() => setShowSource((prev) => !prev)}
          />
          <IconButton
            class="md-code__copy"
            size="xs"
            icon={
              copyFeedback.state() === "copied"
                ? "check"
                : copyFeedback.state() === "failed"
                  ? "alert"
                  : "copy"
            }
            label={copyLabel()}
            data-state={copyFeedback.state()}
            onClick={() => void copyFeedback.copy(props.code)}
          />
          <span class="sr-only" role="status" aria-live="polite">
            {copyFeedback.state() === "copied"
              ? t("chat.markdown.copied")
              : copyFeedback.state() === "failed"
                ? t("chat.markdown.copyFailed")
                : ""}
          </span>
        </div>
      </div>

      <figure
        class="md-visual__stage"
        aria-labelledby={titleId}
        // biome-ignore lint/a11y/noNoninteractiveTabindex: horizontally scrollable visual frame takes focus so keyboard users can scroll wide diagrams.
        tabindex="0"
        hidden={showSource()}
      >
        {props.children}
      </figure>

      <Show when={showSource()}>
        {/* biome-ignore lint/a11y/noNoninteractiveTabindex: horizontally scrollable code block takes focus so keyboard users can scroll wide lines. */}
        <pre class="md-visual__source" tabindex="0">
          <code class="md-visual__code" ref={codeRef}>
            {props.code}
          </code>
        </pre>
      </Show>
    </div>
  );
}
