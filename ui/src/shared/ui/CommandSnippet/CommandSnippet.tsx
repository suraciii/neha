import { createEffect, Show, untrack } from "solid-js";
import type { MessageKey } from "@/shared/i18n";
import { t } from "@/shared/i18n";
import { createCopyFeedback, selectElementText } from "@/shared/lib/interaction";
import Button from "@/shared/ui/Button";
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
  const copyFeedback = createCopyFeedback({
    resetOnFail: false,
    fallbackElement: () => code,
  });
  // The command may follow a field the reader edits (a port, an origin); the
  // initial value is read outside the effect, so it must not join its tracking
  // scope. Changes still reach the effect and the rendered code below.
  let previousCommand = untrack(() => props.command);

  createEffect(
    () => props.command,
    (command) => {
      if (command === previousCommand) return;
      previousCommand = command;
      copyFeedback.reset();
    },
  );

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
        <Button
          class="command-snippet__copy"
          icon={copyFeedback.state() === "copied" ? "check" : "copy"}
          disabled={copyFeedback.state() === "working"}
          onClick={() => void copyFeedback.copy(props.command)}
        >
          {copyFeedback.state() === "working"
            ? t("common.working")
            : copyFeedback.state() === "copied"
              ? t("settings.command.copied")
              : t("settings.command.copy")}
        </Button>
      </div>
      <Show when={copyFeedback.state() === "copied" || copyFeedback.state() === "failed"}>
        <span
          class="command-snippet__status"
          role="status"
          aria-live="polite"
          data-state={copyFeedback.state()}
        >
          {copyFeedback.state() === "copied"
            ? t("settings.command.copied")
            : t("settings.command.copyFailed")}
        </span>
      </Show>
    </div>
  );
}
