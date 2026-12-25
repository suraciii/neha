import { Show } from "solid-js";
import type { MessageKey } from "@/shared/i18n";
import { t } from "@/shared/i18n";
import { selectElementText } from "@/shared/lib/interaction";
import CopyButton from "@/shared/ui/CopyButton";
import "./CommandSnippet.css";

export interface CommandSnippetProps {
  command: string;
  description?: MessageKey;
}

// A command belongs to the Space that served this page. Keep the origin in the
// command itself, never in the locale catalog, so a copied command always names
// the Space the User is looking at.
export default function CommandSnippet(props: CommandSnippetProps) {
  let code: HTMLPreElement | undefined;

  function selectCommand() {
    selectElementText(code);
  }

  return (
    <div class="command-snippet">
      <Show when={props.description}>
        {(description) => <p class="command-snippet__description">{t(description())}</p>}
      </Show>
      <div class="command-snippet__row">
        <pre
          ref={code}
          class="command-snippet__code mono"
          // biome-ignore lint/a11y/noNoninteractiveTabindex: keyboard-selectable command snippet also receives focus on clipboard copy fallback.
          tabindex="0"
          onClick={selectCommand}
          onKeyDown={(event) => {
            if (event.key !== "Enter" && event.key !== " ") return;
            event.preventDefault();
            selectCommand();
          }}
        >
          <code>{props.command}</code>
        </pre>
        <CopyButton
          class="command-snippet__copy"
          variant="quiet"
          size="md"
          value={props.command}
          label={t("settings.command.copy")}
          copiedLabel={t("settings.command.copied")}
          failedLabel={t("settings.command.copyFailed")}
          fallbackElement={() => code}
        />
      </div>
    </div>
  );
}
