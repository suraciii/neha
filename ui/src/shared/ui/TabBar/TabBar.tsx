import type { JSX } from "@solidjs/web";
import "./TabBar.css";

// A page's own navigation: a single-row scrollable list of quiet 32px tab pills
// (40px on a phone), one selected. Items render as `.tab-pill` buttons with
// `role="tab"`, `aria-selected`, and the roving `tabindex` (0 while selected,
// -1 while not). The bar walks the enabled tabs with the arrow keys, Home, and
// End, and activates the tab it lands on.
export default function TabBar(props: {
  label?: string;
  class?: string;
  ref?: (element: HTMLDivElement) => void;
  onKeyDown?: JSX.EventHandlerUnion<HTMLDivElement, KeyboardEvent>;
  children?: JSX.Element;
}) {
  let list: HTMLDivElement | undefined;

  // Solid accepts a plain handler or a bound `[handler, data]` pair; both run
  // first, on the bar, so the page can claim a key before the walk starts.
  function callOwner(event: KeyboardEvent & { currentTarget: HTMLDivElement; target: Element }) {
    const handler = props.onKeyDown;
    if (handler === undefined) return;
    if (Array.isArray(handler)) {
      const bound = handler as unknown as [(data: unknown, event: KeyboardEvent) => void, unknown];
      bound[0].call(event.currentTarget, bound[1], event);
    } else {
      const plain = handler as unknown as (event: KeyboardEvent) => void;
      plain.call(event.currentTarget, event);
    }
  }

  function onKeyDown(event: KeyboardEvent & { currentTarget: HTMLDivElement; target: Element }) {
    callOwner(event);
    if (event.defaultPrevented || event.isComposing) return;
    const tabs = Array.from(
      list?.querySelectorAll<HTMLButtonElement>('[role="tab"]:not(:disabled)') ?? [],
    );
    if (tabs.length === 0) return;
    // A keyboard event names the tab it came from, which is the focused one
    // in a real page; the event target keeps a dispatched key honest too.
    const focused = tabs.indexOf(document.activeElement as HTMLButtonElement);
    const origin =
      event.target instanceof Element
        ? event.target.closest<HTMLButtonElement>('[role="tab"]')
        : null;
    const originAt = origin === null ? -1 : tabs.indexOf(origin);
    // A key that arrives on the bar itself (no tab focused yet) acts from the
    // tab the page last chose.
    const at =
      originAt !== -1
        ? originAt
        : focused !== -1
          ? focused
          : tabs.findIndex((tab) => tab.getAttribute("aria-selected") === "true");
    let next = -1;
    if (event.key === "ArrowRight") next = at < 0 ? 0 : (at + 1) % tabs.length;
    else if (event.key === "ArrowLeft") {
      next = at < 0 ? tabs.length - 1 : (at - 1 + tabs.length) % tabs.length;
    } else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = tabs.length - 1;
    if (next < 0 || tabs.length === 1) return;
    event.preventDefault();
    const tab = tabs[next];
    // The tab activates through the page's own handler, so the page keeps one
    // way to change its view however the change was asked for.
    tab?.focus();
    tab?.click();
  }

  return (
    <div
      ref={(element) => {
        list = element;
        props.ref?.(element);
      }}
      role="tablist"
      class={["tab-bar", props.class ?? ""].filter(Boolean).join(" ")}
      aria-label={props.label}
      onKeyDown={onKeyDown}
    >
      {props.children}
    </div>
  );
}
