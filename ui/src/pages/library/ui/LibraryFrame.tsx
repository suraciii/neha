import type { JSX } from "@solidjs/web";
import { Show } from "solid-js";
import "./LibraryPage.css";

// The Plugins page's shell-less frame: Settings owns the modal and its fixed
// header, so the page only lays out an optional standalone header, its one
// scrolling body, and the reading column. The page itself owns scroll and focus
// restoration between its same-level surfaces.
export interface LibraryFrameProps {
  nested?: boolean;
  /** A standalone header for direct renders; Settings supplies its own head. */
  header?: JSX.Element;
  scrollRef?: (element: HTMLDivElement) => void;
  children: JSX.Element;
}

export default function LibraryFrame(props: LibraryFrameProps) {
  return (
    <div class={`library-frame${props.nested ? " library-frame--read" : ""}`}>
      <Show when={props.header}>
        {(header) => <div class="library-frame__bar">{header()}</div>}
      </Show>
      <div
        ref={(element) => {
          props.scrollRef?.(element);
        }}
        class="library-scroll"
      >
        <div class="library-scroll__column">{props.children}</div>
      </div>
    </div>
  );
}
