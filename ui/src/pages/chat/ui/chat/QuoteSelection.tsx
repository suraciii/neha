import { Portal } from "@solidjs/web";
import { createEffect, createSignal, onCleanup, Show, untrack } from "solid-js";
import { t } from "@/shared/i18n";
import Icon from "@/shared/ui/Icon";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import type { ChatQuote } from "../../model/chatQuote";
import {
  placeQuoteSelection,
  type QuotePlacement,
  type QuoteSelectionCandidate,
  quoteSentenceAt,
  quoteSourceForTap,
  readQuoteSelection,
} from "./quoteRange";
import "./QuoteSelection.css";

export interface QuoteSelectionProps {
  root: () => HTMLElement | undefined;
  conversationId: string;
  onQuote: (quote: ChatQuote) => void;
  disabled?: boolean;
  /** Paused while the one-to-one selection bar owns the selection. */
  suppress?: boolean;
}

interface PlacedCandidate extends QuoteSelectionCandidate {
  placement: QuotePlacement;
}

function coarsePointer(): boolean {
  return (
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(pointer: coarse)").matches
  );
}

function estimatedSize() {
  const narrow =
    typeof window !== "undefined" &&
    typeof window.matchMedia === "function" &&
    window.matchMedia("(max-width: 900px)").matches;
  return { width: 88, height: narrow ? 44 : 36 };
}

function sameRange(left: Range, right: Range): boolean {
  return (
    left.startContainer === right.startContainer &&
    left.startOffset === right.startOffset &&
    left.endContainer === right.endContainer &&
    left.endOffset === right.endOffset
  );
}

interface TapPoint {
  node: Node;
  offset: number;
}

function pointAtTap(event: MouseEvent, source: HTMLElement): TapPoint | null {
  const document = source.ownerDocument;
  const pointDocument = document as Document & {
    caretRangeFromPoint?: (x: number, y: number) => Range | null;
    caretPositionFromPoint?: (x: number, y: number) => { offsetNode: Node; offset: number } | null;
  };
  const range = pointDocument.caretRangeFromPoint?.(event.clientX, event.clientY);
  if (range && source.contains(range.startContainer)) {
    return { node: range.startContainer, offset: range.startOffset };
  }
  const position = pointDocument.caretPositionFromPoint?.(event.clientX, event.clientY);
  if (position && source.contains(position.offsetNode)) {
    return { node: position.offsetNode, offset: position.offset };
  }
  const selection = document.getSelection();
  if (selection?.isCollapsed && selection.anchorNode && source.contains(selection.anchorNode)) {
    return { node: selection.anchorNode, offset: selection.anchorOffset };
  }
  const target = event.target instanceof Element ? event.target : null;
  if (!target) return null;
  const walker = document.createTreeWalker(target, NodeFilter.SHOW_TEXT);
  const node = walker.nextNode();
  return node ? { node, offset: 0 } : null;
}

function QuoteTakeButton(props: {
  buttonRef: (element: HTMLButtonElement) => void;
  label: string;
  disabled?: boolean;
  left: number;
  top: number;
  onPointerDown: (event: PointerEvent) => void;
  onClick: () => void;
}) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.label,
    anchor,
    disabled: () => Boolean(props.disabled),
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={(element) => {
          setAnchor(element);
          props.buttonRef(element);
        }}
        class="chat-quote-take"
        type="button"
        data-quote-take=""
        aria-label={props.label}
        disabled={props.disabled}
        style={{
          left: `${props.left}px`,
          top: `${props.top}px`,
        }}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={(event) => {
          tip.onPointerDown();
          props.onPointerDown(event);
        }}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClick}
      >
        <Icon name="quote" />
        <span>{t("chat.quote.take")}</span>
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.label}
        onClose={tip.hide}
      />
    </>
  );
}

export default function QuoteSelection(props: QuoteSelectionProps) {
  const [candidate, setCandidate] = createSignal<PlacedCandidate | null>(null);
  let button: HTMLButtonElement | undefined;
  let selecting = false;

  function selectionMatches(range: Range): boolean {
    const selection = document.getSelection();
    return selection?.rangeCount === 1 && sameRange(selection.getRangeAt(0), range);
  }

  function dismiss(removeSelection: boolean) {
    const current = candidate();
    const wasSelecting = selecting;
    selecting = false;
    setCandidate(null);
    if (removeSelection && (current ? selectionMatches(current.range) : wasSelecting)) {
      document.getSelection()?.removeAllRanges();
    }
  }

  function refresh() {
    if (props.disabled) {
      dismiss(false);
      return;
    }
    if (props.suppress) {
      selecting = false;
      setCandidate(null);
      return;
    }
    const root = props.root();
    const next = readQuoteSelection(document.getSelection(), root);
    if (!next || !root) {
      setCandidate(null);
      return;
    }
    const placement = placeQuoteSelection(next, root, estimatedSize(), coarsePointer());
    setCandidate(placement ? { ...next, placement } : null);
  }

  function onSelectionChange() {
    if (!props.suppress && !selecting) refresh();
  }

  function onPointerDown(event: PointerEvent) {
    if (props.suppress || event.button !== 0) return;
    const target = event.target;
    if (!(target instanceof Node) || button?.contains(target)) return;
    const root = props.root();
    if (
      target instanceof Element &&
      root?.contains(target) &&
      target.closest("[data-quote-source]")
    ) {
      selecting = true;
      setCandidate(null);
      return;
    }
    // A press on empty space or another surface closes the action without
    // stealing the click or changing the User's draft.
    dismiss(false);
  }

  function onPointerUp() {
    if (props.suppress || !selecting) return;
    selecting = false;
    refresh();
  }

  function onPointerCancel() {
    if (props.suppress || !selecting) return;
    selecting = false;
    refresh();
  }

  function onKeyDown(event: KeyboardEvent) {
    if (props.suppress || event.key !== "Escape" || event.defaultPrevented || !candidate()) return;
    event.preventDefault();
    event.stopPropagation();
    dismiss(true);
  }

  function onFocusIn(event: FocusEvent) {
    if (props.suppress) return;
    const current = candidate();
    if (!current || !(event.target instanceof Node) || button?.contains(event.target)) return;
    if (!current.source.contains(event.target)) dismiss(false);
  }

  function onClick(event: MouseEvent) {
    if (props.suppress) return;
    // A completed tap is enough on touch: the browser already suppressed the
    // click after a scroll, and no pointer default is prevented here. Native
    // long-press selections, handles, Copy and link activation keep precedence.
    if (!coarsePointer() || event.button !== 0 || event.defaultPrevented || event.detail > 1)
      return;
    const target = event.target;
    if (!(target instanceof Node)) return;
    const source = quoteSourceForTap(target, props.root());
    if (!source) return;
    const selection = document.getSelection();
    if (selection && !selection.isCollapsed) return;
    const point = pointAtTap(event, source);
    if (!point) return;
    const range = quoteSentenceAt(source, point.node, point.offset);
    if (!range) return;
    selection?.removeAllRanges();
    selection?.addRange(range);
    refresh();
  }

  function takeQuote() {
    const current = candidate();
    if (!current || props.disabled) return;
    if (!selectionMatches(current.range)) {
      refresh();
      return;
    }
    dismiss(true);
    props.onQuote(current.quote);
  }

  let shownConversation = untrack(() => props.conversationId);
  createEffect(
    () => ({
      conversation: props.conversationId,
      disabled: props.disabled === true,
      suppress: props.suppress === true,
    }),
    ({ conversation, disabled, suppress }) => {
      if (conversation !== shownConversation || disabled) {
        shownConversation = conversation;
        untrack(() => dismiss(true));
        return;
      }
      if (suppress) {
        selecting = false;
        setCandidate(null);
      }
    },
  );

  createEffect(
    () => candidate(),
    (current) => {
      if (!current) return;
      // The first placement uses a conservative size so the action appears in
      // the same task. Measure the real localized pill before settling it.
      queueMicrotask(() => {
        if (untrack(candidate) !== current || !button) return;
        const box = button.getBoundingClientRect();
        if (box.width <= 0 || box.height <= 0) return;
        const root = untrack(() => props.root());
        if (!root) return;
        const placement = placeQuoteSelection(current, root, box, coarsePointer());
        if (!placement) {
          setCandidate(null);
          return;
        }
        if (
          Math.abs(placement.left - current.placement.left) > 0.5 ||
          Math.abs(placement.top - current.placement.top) > 0.5
        ) {
          setCandidate({ ...current, placement });
        }
      });
    },
  );

  if (typeof document !== "undefined") {
    document.addEventListener("selectionchange", onSelectionChange);
    document.addEventListener("pointerdown", onPointerDown);
    document.addEventListener("pointerup", onPointerUp);
    document.addEventListener("pointercancel", onPointerCancel);
    document.addEventListener("keydown", onKeyDown);
    document.addEventListener("focusin", onFocusIn);
    document.addEventListener("click", onClick);
    window.addEventListener("scroll", refresh, { capture: true, passive: true });
    window.addEventListener("resize", refresh);
    window.addEventListener("blur", onBlur);
    const visual = window.visualViewport;
    visual?.addEventListener("resize", refresh);
    visual?.addEventListener("scroll", refresh);
    onCleanup(() => {
      document.removeEventListener("selectionchange", onSelectionChange);
      document.removeEventListener("pointerdown", onPointerDown);
      document.removeEventListener("pointerup", onPointerUp);
      document.removeEventListener("pointercancel", onPointerCancel);
      document.removeEventListener("keydown", onKeyDown);
      document.removeEventListener("focusin", onFocusIn);
      document.removeEventListener("click", onClick);
      window.removeEventListener("scroll", refresh, true);
      window.removeEventListener("resize", refresh);
      window.removeEventListener("blur", onBlur);
      visual?.removeEventListener("resize", refresh);
      visual?.removeEventListener("scroll", refresh);
      const current = untrack(candidate);
      if (selecting) document.getSelection()?.removeAllRanges();
      else if (current && selectionMatches(current.range))
        document.getSelection()?.removeAllRanges();
      selecting = false;
    });
  }

  function onBlur() {
    dismiss(false);
  }

  return (
    <Show when={candidate()}>
      {(current) => (
        <Portal>
          <QuoteTakeButton
            buttonRef={(element) => {
              button = element;
            }}
            label={t("chat.quote.selection")}
            disabled={props.disabled}
            left={current().placement.left}
            top={current().placement.top}
            onPointerDown={(event) => {
              if (event.button === 0) event.preventDefault();
            }}
            onClick={takeQuote}
          />
        </Portal>
      )}
    </Show>
  );
}
