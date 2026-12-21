import { t } from "@/shared/i18n";
import { createCopyFeedback } from "@/shared/lib/interaction";
import IconButton from "../IconButton";

export interface CodeBlockProps {
  code: string;
  lang?: string | null;
  ref?: (el: HTMLDivElement) => void;
}

export default function CodeBlock(props: CodeBlockProps) {
  let codeRef: HTMLElement | undefined;
  const copyFeedback = createCopyFeedback({
    fallbackElement: () => codeRef,
  });

  const label = () =>
    copyFeedback.state() === "copied"
      ? t("chat.markdown.copied")
      : copyFeedback.state() === "failed"
        ? t("chat.markdown.copyFailed")
        : t("chat.markdown.copyCode");

  return (
    <div class="md-code" ref={props.ref}>
      <div class="md-code__head">
        <span class="md-code__lang">{props.lang || t("chat.markdown.code")}</span>
        <IconButton
          class="md-code__copy"
          size="sm"
          icon={
            copyFeedback.state() === "copied"
              ? "check"
              : copyFeedback.state() === "failed"
                ? "alert"
                : "copy"
          }
          label={label()}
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
      {/* biome-ignore lint/a11y/noNoninteractiveTabindex: horizontally scrollable code block takes focus so keyboard users can scroll wide lines. */}
      <pre tabindex="0">
        <code ref={codeRef}>{props.code}</code>
      </pre>
    </div>
  );
}
