import { fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import TabBar from "@/shared/ui/TabBar";

afterEach(() => {
  document.body.replaceChildren();
});

const TABS = ["Stream", "Threads", "Canvas"] as const;

// The bar the pages render: one selected tab, the other tabs out of the tab
// order, and the page's own handler choosing the view.
function tabs(options: { disabled?: string } = {}) {
  const [value, setValue] = createSignal<(typeof TABS)[number]>("Stream");
  const view = render(() => (
    <TabBar label="Group view">
      {TABS.map((name) => (
        <button
          type="button"
          role="tab"
          class="tab-pill"
          aria-selected={value() === name ? "true" : "false"}
          tabindex={value() === name ? 0 : -1}
          disabled={options.disabled === name}
          onClick={() => setValue(name)}
        >
          {name}
        </button>
      ))}
    </TabBar>
  ));
  return { view, value };
}

function key(name: string) {
  flush(() => fireEvent.keyDown(document.activeElement as Element, { key: name }));
}

describe("the tab bar", () => {
  it("walks the enabled tabs with the arrow keys and activates each one", () => {
    const { view, value } = tabs({ disabled: "Threads" });
    const stream = view.getByText("Stream");
    stream.focus();

    key("ArrowRight");
    expect(value()).toBe("Canvas");
    expect(document.activeElement?.textContent).toBe("Canvas");
    expect(stream.getAttribute("aria-selected")).toBe("false");

    key("ArrowRight");
    expect(value()).toBe("Stream");
    key("ArrowLeft");
    expect(value()).toBe("Canvas");
  });

  it("jumps to the ends with Home and End", () => {
    const { view, value } = tabs();
    view.getByText("Threads").focus();

    key("Home");
    expect(value()).toBe("Stream");
    key("End");
    expect(value()).toBe("Canvas");
  });

  it("lets the page's own key handler run first and stop the walk", () => {
    const [value, setValue] = createSignal(TABS[0] as (typeof TABS)[number]);
    const own = vi.fn();
    const view = render(() => (
      <TabBar
        label="Group view"
        onKeyDown={(event) => {
          own(event);
          if (event.key === "End") event.preventDefault();
        }}
      >
        {TABS.map((name) => (
          <button
            type="button"
            role="tab"
            class="tab-pill"
            aria-selected={value() === name ? "true" : "false"}
            tabindex={value() === name ? 0 : -1}
            onClick={() => setValue(name)}
          >
            {name}
          </button>
        ))}
      </TabBar>
    ));
    view.getByText("Stream").focus();

    key("End");
    expect(own).toHaveBeenCalledTimes(1);
    // The page claimed End, so the bar leaves the selection alone.
    expect(value()).toBe("Stream");
    expect(document.activeElement?.textContent).toBe("Stream");
  });

  it("leaves other keys to the page", () => {
    const { value } = tabs();
    (document.querySelector('[role="tab"]') as HTMLButtonElement).focus();
    key("ArrowDown");
    expect(value()).toBe("Stream");
  });
});

describe("the tab bar's boundaries", () => {
  it("runs a bound page handler with its data and lets it claim the key", () => {
    const [value, setValue] = createSignal(TABS[0] as (typeof TABS)[number]);
    const own = vi.fn();
    const view = render(() => (
      <TabBar
        label="Group view"
        onKeyDown={[
          (data: string, event: KeyboardEvent) => {
            own(data);
            if (event.key === "ArrowRight") event.preventDefault();
          },
          "page",
        ]}
      >
        {TABS.map((name) => (
          <button
            type="button"
            role="tab"
            class="tab-pill"
            aria-selected={value() === name ? "true" : "false"}
            tabindex={value() === name ? 0 : -1}
            onClick={() => setValue(name)}
          >
            {name}
          </button>
        ))}
      </TabBar>
    ));
    const stream = view.getByText("Stream");
    stream.focus();
    flush(() => fireEvent.keyDown(stream, { key: "ArrowRight" }));

    expect(own).toHaveBeenCalledWith("page");
    // The page claimed the key, so the bar did not move the selection.
    expect(value()).toBe("Stream");
  });

  it("leaves a composing key to the input method", () => {
    const { value } = tabs();
    (document.querySelector('[role="tab"]') as HTMLButtonElement).focus();
    flush(() =>
      fireEvent.keyDown(
        document.activeElement as Element,
        { key: "ArrowRight", isComposing: true } as KeyboardEventInit,
      ),
    );
    expect(value()).toBe("Stream");
  });

  it("does nothing without tabs", () => {
    render(() => <TabBar label="Empty" />);
    const bar = document.querySelector<HTMLElement>('[role="tablist"]');
    if (!bar) throw new Error("no tab list");
    const event = new KeyboardEvent("keydown", {
      key: "ArrowRight",
      bubbles: true,
      cancelable: true,
    });
    bar.dispatchEvent(event);
    expect(event.defaultPrevented).toBe(false);
  });

  it("does not re-choose a single tab", () => {
    const choose = vi.fn();
    const view = render(() => (
      <TabBar label="Only">
        <button
          type="button"
          role="tab"
          class="tab-pill"
          aria-selected="true"
          tabindex={0}
          onClick={choose}
        >
          Only
        </button>
      </TabBar>
    ));
    const only = view.getByText("Only");
    only.focus();
    flush(() => fireEvent.keyDown(only, { key: "ArrowRight" }));
    expect(choose).not.toHaveBeenCalled();
  });
});
