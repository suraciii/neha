import { createSignal, Show } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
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
  const clearLabel = () => t("chat.quote.clear");
  const [openAnchor, setOpenAnchor] = createSignal<HTMLButtonElement>();
  const [clearAnchor, setClearAnchor] = createSignal<HTMLButtonElement>();
  const openTip = useTooltip({
    content: label,
    anchor: openAnchor,
    disabled: () => !props.onOpen,
    describe: () => false,
    keyboardFocusOnly: true,
  });
  const clearTip = useTooltip({
    content: clearLabel,
    anchor: clearAnchor,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <div class="composer__quote" data-composer-quote>
      <button
        ref={setOpenAnchor}
        type="button"
        class="composer__quote-open"
        data-quote-open=""
        aria-label={label()}
        disabled={!props.onOpen}
        onMouseEnter={openTip.onMouseEnter}
        onMouseLeave={openTip.onMouseLeave}
        onPointerDown={(event) => {
          openTip.onPointerDown();
          keepFieldFocus(event);
        }}
        onFocus={openTip.onFocusIn}
        onBlur={openTip.onFocusOut}
        onClick={() => props.onOpen?.(props.quote)}
      >
        <span class="composer__quote-mark" aria-hidden="true">
          <Icon name="quote" size="sm" />
        </span>
        <span class="composer__quote-text" dir="auto">
          {props.quote.text}
        </span>
      </button>
      <TooltipPopover
        anchor={openAnchor()}
        open={openTip.open()}
        tooltipId={openTip.tooltipId}
        content={label()}
        onClose={openTip.hide}
      />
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
        ref={setClearAnchor}
        type="button"
        class="composer__quote-clear"
        data-quote-clear=""
        aria-label={clearLabel()}
        onMouseEnter={clearTip.onMouseEnter}
        onMouseLeave={clearTip.onMouseLeave}
        onPointerDown={(event) => {
          clearTip.onPointerDown();
          keepFieldFocus(event);
        }}
        onFocus={clearTip.onFocusIn}
        onBlur={clearTip.onFocusOut}
        onClick={props.onClear}
      >
        <Icon name="x" size="sm" />
      </button>
      <TooltipPopover
        anchor={clearAnchor()}
        open={clearTip.open()}
        tooltipId={clearTip.tooltipId}
        content={clearLabel()}
        onClose={clearTip.hide}
      />
    </div>
  );
}
