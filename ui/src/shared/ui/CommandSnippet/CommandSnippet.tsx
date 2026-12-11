import { createEffect, createSignal, onCleanup, Show, untrack } from "solid-js";
import type { MessageKey } from "@/shared/i18n";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import "./CommandSnippet.css";

export interface CommandSnippetProps {
  command: string;
  description?: MessageKey;
}

type CopyState = "idle" | "working" | "copied" | "failed";

// A command belongs to the Space that served this page. Keep the origin in the
// command itself, never in the locale catalog, so a copied command always names
// the Space the User is looking at.
export default function CommandSnippet(props: CommandSnippetProps) {
  const [copyState, setCopyState] = createSignal<CopyState>("idle");
  let copyRequest = 0;
  let code: HTMLPreElement | undefined;
  // The command may follow a field the reader edits (a port, an origin); the
  // initial value is read outside the effect, so it must not join its tracking
  // scope. Changes still reach the effect and the rendered code below.
  let previousCommand = untrack(() => props.command);

  createEffect(
    () => props.command,
    (command) => {
      if (command === previousCommand) return;
      previousCommand = command;
      copyRequest += 1;
      setCopyState("idle");
    },
  );
  onCleanup(() => {
    copyRequest += 1;
  });

  function selectCommand() {
    if (!code) return;
    const selection = window.getSelection();
    if (!selection) return;
    const range = document.createRange();
    range.selectNodeContents(code);
    selection.removeAllRanges();
    selection.addRange(range);
  }

  async function copy() {
    const request = ++copyRequest;
    setCopyState("working");
    try {
      await navigator.clipboard.writeText(props.command);
      if (request !== copyRequest) return;
      setCopyState("copied");
    } catch {
      if (request !== copyRequest) return;
      // Clipboard access can be refused. Select the wrapped command so the
      // keyboard's normal copy action remains a complete fallback.
      setCopyState("failed");
      code?.focus();
      selectCommand();
    }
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
        <button
          class="btn btn--quiet command-snippet__copy"
          type="button"
          disabled={copyState() === "working"}
          onClick={() => void copy()}
        >
          <Icon name="copy" size="sm" />
          {copyState() === "working" ? t("common.working") : t("settings.command.copy")}
        </button>
      </div>
      <Show when={copyState() === "copied" || copyState() === "failed"}>
        <span
          class="command-snippet__status"
          role="status"
          aria-live="polite"
          data-state={copyState()}
        >
          {copyState() === "copied"
            ? t("settings.command.copied")
            : t("settings.command.copyFailed")}
        </span>
      </Show>
    </div>
  );
}
