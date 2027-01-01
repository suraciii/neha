import { createMemo, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import CopyButton from "@/shared/ui/CopyButton";

export interface CodeBlockProps {
  code: string;
  lang?: string | null;
  ref?: (el: HTMLDivElement) => void;
}

function isDiffLanguage(lang: string | null | undefined): boolean {
  const normalized = lang?.trim().toLowerCase();
  return normalized === "diff" || normalized === "patch";
}

function diffLineClass(line: string): string {
  if (line.startsWith("@@")) return "md-diff-line md-diff-line--hunk";
  if (
    line.startsWith("diff --git ") ||
    line.startsWith("index ") ||
    line === "+++" ||
    line.startsWith("+++ ") ||
    line.startsWith("+++\t") ||
    line === "---" ||
    line.startsWith("--- ") ||
    line.startsWith("---\t")
  ) {
    return "md-diff-line md-diff-line--meta";
  }
  if (line.startsWith("+")) return "md-diff-line md-diff-line--add";
  if (line.startsWith("-")) return "md-diff-line md-diff-line--remove";
  return "md-diff-line";
}

export default function CodeBlock(props: CodeBlockProps) {
  let codeRef: HTMLElement | undefined;

  const isDiff = () => isDiffLanguage(props.lang);
  const diffLines = createMemo(() =>
    isDiff()
      ? props.code.split("\n").map((text) => ({ text, className: diffLineClass(text) }))
      : [],
  );

  return (
    <div class={isDiff() ? "md-code md-code--diff" : "md-code"} ref={props.ref}>
      <div class="md-code__head">
        <span class="md-code__lang">{props.lang || t("chat.markdown.code")}</span>
        <CopyButton
          class="md-code__copy"
          size="xs"
          value={props.code}
          label={t("chat.markdown.copyCode")}
          copiedLabel={t("chat.markdown.copied")}
          failedLabel={t("chat.markdown.copyFailed")}
          preferAbove
          fallbackElement={() => codeRef}
        />
      </div>
      {/* biome-ignore lint/a11y/noNoninteractiveTabindex: horizontally scrollable code block takes focus so keyboard users can scroll wide lines. */}
      <pre tabindex="0">
        <code ref={codeRef}>
          <Show when={isDiff()} fallback={props.code}>
            <For each={diffLines()}>
              {(line) => <span class={line.className}>{line.text}</span>}
            </For>
          </Show>
        </code>
      </pre>
    </div>
  );
}
