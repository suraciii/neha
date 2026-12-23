import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { resetTooltipModality } from "@/shared/ui/Tooltip";
import SearchInput from "./SearchInput";

afterEach(() => {
  vi.useRealTimers();
  resetTooltipModality();
  cleanup();
  document.body.replaceChildren();
});

describe("SearchInput", () => {
  it("uses the shared clear label unless the caller names it", () => {
    vi.useFakeTimers();
    const view = render(() => <SearchInput value="hello" onInput={() => undefined} />);
    const clear = view.container.querySelector<HTMLButtonElement>(".search-input__clear");
    if (!clear) throw new Error("no clear control");
    expect(clear.getAttribute("aria-label")).toBe("Clear search");
    expect(clear.getAttribute("title")).toBeNull();

    fireEvent.mouseEnter(clear);
    vi.advanceTimersByTime(350);
    flush();
    expect(document.querySelector('[role="tooltip"]')?.textContent).toBe("Clear search");
    fireEvent.mouseLeave(clear);
    flush();
    expect(document.querySelector('[role="tooltip"]')).toBeNull();

    const named = render(() => (
      <SearchInput value="hello" onInput={() => undefined} clearLabel="Clear the filter" />
    ));
    expect(named.container.querySelector(".search-input__clear")?.getAttribute("aria-label")).toBe(
      "Clear the filter",
    );
  });

  it("runs a bound key handler first and clears only when it did not claim Escape", () => {
    const [query, setQuery] = createSignal("hello");
    const owner = vi.fn();
    const view = render(() => (
      <SearchInput
        value={query()}
        onInput={setQuery}
        onKeyDown={[
          (data: string, event: KeyboardEvent) => {
            owner(data);
            if (event.key === "Escape") event.preventDefault();
          },
          "palette",
        ]}
      />
    ));
    const input = view.container.querySelector<HTMLInputElement>("input");
    if (!input) throw new Error("no input");
    flush(() => fireEvent.keyDown(input, { key: "Escape" }));
    expect(owner).toHaveBeenCalledWith("palette");
    // The owner claimed Escape, so the field keeps its value.
    expect(query()).toBe("hello");

    const plain = render(() => (
      <SearchInput
        value={query()}
        onInput={setQuery}
        onKeyDown={(event) => {
          if (event.key === "Escape") event.preventDefault();
        }}
      />
    ));
    const plainInput = plain.container.querySelector<HTMLInputElement>("input");
    if (!plainInput) throw new Error("no plain input");
    flush(() => fireEvent.keyDown(plainInput, { key: "Escape" }));
    expect(query()).toBe("hello");

    plain.unmount();
    const open = render(() => <SearchInput value={query()} onInput={setQuery} />);
    const openInput = open.container.querySelector<HTMLInputElement>("input");
    if (!openInput) throw new Error("no open input");
    flush(() => fireEvent.keyDown(openInput, { key: "Escape" }));
    expect(query()).toBe("");
  });

  it("passes Combobox ARIA through to the field and leaves role unset by default", () => {
    const view = render(() => (
      <SearchInput
        value=""
        onInput={() => undefined}
        ariaLabel="Search options"
        role="combobox"
        ariaExpanded={true}
        ariaControls="options-list"
        ariaActiveDescendant="option-1"
        ariaAutocomplete="list"
        ariaHasPopup="listbox"
        ariaDescribedBy="options-hint"
      />
    ));
    const input = view.container.querySelector<HTMLInputElement>("input");
    if (!input) throw new Error("no input");
    expect(input.getAttribute("role")).toBe("combobox");
    expect(input.getAttribute("aria-expanded")).toBe("true");
    expect(input.getAttribute("aria-controls")).toBe("options-list");
    expect(input.getAttribute("aria-activedescendant")).toBe("option-1");
    expect(input.getAttribute("aria-autocomplete")).toBe("list");
    expect(input.getAttribute("aria-haspopup")).toBe("listbox");
    expect(input.getAttribute("aria-describedby")).toBe("options-hint");

    const plain = render(() => <SearchInput value="" onInput={() => undefined} />);
    expect(plain.container.querySelector("input")?.hasAttribute("role")).toBe(false);
  });

  it("hides the clear control and keeps its value when disabled", () => {
    const [query, setQuery] = createSignal("kept");
    const view = render(() => <SearchInput value={query()} onInput={setQuery} disabled />);
    const input = view.container.querySelector<HTMLInputElement>("input");
    if (!input) throw new Error("no input");
    expect(input.disabled).toBe(true);
    expect(view.container.querySelector(".search-input__clear")).toBeNull();
    flush(() => fireEvent.keyDown(input, { key: "Escape" }));
    expect(query()).toBe("kept");
  });

  it("shows the shortcut as a decorative shared Kbd cap", () => {
    const view = render(() => <SearchInput value="" onInput={() => undefined} shortcut="/" />);
    const cap = view.container.querySelector<HTMLElement>(".search-input__shortcut");
    if (!cap) throw new Error("no shortcut cap");
    expect(cap.tagName).toBe("KBD");
    expect(cap.classList.contains("kbd")).toBe(true);
    expect(cap.textContent).toBe("/");
    expect(cap.getAttribute("aria-hidden")).toBe("true");

    // Typing replaces the hint.
    const filled = render(() => (
      <SearchInput value="budget" onInput={() => undefined} shortcut="/" />
    ));
    expect(filled.container.querySelector(".search-input__shortcut")).toBeNull();
  });
});
