import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import type { ChatQuote } from "../../model/chatQuote";
import "./ComposerQuote.css";

export interface ComposerQuoteProps {
  quote: ChatQuote;
  canUndo?: boolean;
  onOpen?: (quote: ChatQuote) => void;
  onClear: () => void;
  onUndo: () => void;
}

// The quote belongs to the draft, not to a Message preview. Its text is the
// one action: press it to locate the source without taking the field's focus.
export default function ComposerQuote(props: ComposerQuoteProps) {
  const keepFieldFocus = (event: PointerEvent) => {
    if (event.button === 0) event.preventDefault();
  };
  const label = () => t("chat.quote.open", { text: props.quote.text });

  return (
    <div class="composer__quote" data-composer-quote>
      <button
        type="button"
        class="composer__quote-open"
        data-quote-open=""
        aria-label={label()}
        title={label()}
        disabled={!props.onOpen}
        onPointerDown={keepFieldFocus}
        onClick={() => props.onOpen?.(props.quote)}
      >
        <span class="composer__quote-mark" aria-hidden="true">
          <Icon name="quote" size="sm" />
        </span>
        <span class="composer__quote-text" dir="auto">
          {props.quote.text}
        </span>
      </button>
      <Show when={props.canUndo}>
        <button
          type="button"
          class="composer__quote-undo"
          data-quote-undo=""
          onPointerDown={keepFieldFocus}
          onClick={props.onUndo}
        >
          {t("chat.quote.undo")}
        </button>
      </Show>
      <button
        type="button"
        class="composer__quote-clear"
        data-quote-clear=""
        aria-label={t("chat.quote.clear")}
        title={t("chat.quote.clear")}
        onPointerDown={keepFieldFocus}
        onClick={props.onClear}
      >
        <Icon name="x" size="sm" />
      </button>
    </div>
  );
}
