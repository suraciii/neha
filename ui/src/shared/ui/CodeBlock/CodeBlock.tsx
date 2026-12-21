import { Show } from "solid-js";

import CopyButton from "@/shared/ui/CopyButton";
import "./CodeBlock.css";

export interface CodeBlockProps {
  code: string;
  /** Optional human label for the block, such as "Command" or "Output". */
  label?: string;
  /** Optional language name shown in the header. */
  language?: string;
  /** Wrap long lines instead of scrolling horizontally. */
  wrap?: boolean;
  /** CopyButton labels; callers supply their own words. */
  copyLabel: string;
  copiedLabel: string;
  failedLabel: string;
  class?: string;
}

// One code or command-output block: a focusable, scrollable <pre><code> with a
// header that carries its label, language, and copy action. A failed copy
// falls back to selecting the block's text.
export default function CodeBlock(props: CodeBlockProps) {
  let codeEl: HTMLPreElement | undefined;

  return (
    <div
      class={["code-block", props.wrap ? "code-block--wrap" : "", props.class ?? ""]
        .filter(Boolean)
        .join(" ")}
    >
      <div class="code-block__head">
        <Show when={props.label}>
          {(label) => <span class="code-block__label">{label()}</span>}
        </Show>
        <Show when={props.language}>
          {(language) => <span class="code-block__language">{language()}</span>}
        </Show>
        <CopyButton
          class="code-block__copy"
          value={props.code}
          label={props.copyLabel}
          copiedLabel={props.copiedLabel}
          failedLabel={props.failedLabel}
          fallbackElement={() => codeEl}
        />
      </div>
      {/* biome-ignore lint/a11y/useSemanticElements: a code block stays a <pre>; role="group" only names the scrollable block for its label. */}
      {/* biome-ignore lint/a11y/noNoninteractiveTabindex: scrollable code block takes focus for keyboard scrolling and clipboard copy fallback. */}
      <pre ref={codeEl} class="code-block__pre" role="group" tabindex="0" aria-label={props.label}>
        <code class="code-block__code">{props.code}</code>
      </pre>
    </div>
  );
}
