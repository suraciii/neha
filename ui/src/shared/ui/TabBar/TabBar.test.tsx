import { fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import TabBar, { Tab, TabPanel } from "@/shared/ui/TabBar";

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

describe("the Tab and TabPanel primitives", () => {
  it("renders tab roles with controls, roving tab stops, and a linked panel", () => {
    const [value, setValue] = createSignal<(typeof TABS)[number]>("Stream");
    const view = render(() => (
      <div>
        <TabBar label="Group view">
          {TABS.map((name) => (
            <Tab
              id={`tab-${name}`}
              controls={`panel-${name}`}
              selected={value() === name}
              onClick={() => setValue(name)}
            >
              {name}
            </Tab>
          ))}
        </TabBar>
        <TabPanel id={`panel-${value()}`} labelledBy={`tab-${value()}`}>
          {value()} panel
        </TabPanel>
      </div>
    ));
    const tabs = Array.from(view.container.querySelectorAll<HTMLButtonElement>('[role="tab"]'));
    expect(tabs.map((tab) => tab.className)).toEqual(["tab-pill", "tab-pill", "tab-pill"]);
    expect(tabs[0]?.id).toBe("tab-Stream");
    expect(tabs[0]?.getAttribute("aria-controls")).toBe("panel-Stream");
    expect(tabs.map((tab) => tab.getAttribute("aria-selected"))).toEqual([
      "true",
      "false",
      "false",
    ]);
    expect(tabs.map((tab) => tab.getAttribute("tabindex"))).toEqual(["0", "-1", "-1"]);

    const panel = view.container.querySelector<HTMLElement>('[role="tabpanel"]');
    if (!panel) throw new Error("no tab panel");
    expect(panel.className).toBe("tab-panel");
    expect(panel.id).toBe("panel-Stream");
    expect(panel.getAttribute("aria-labelledby")).toBe("tab-Stream");
    expect(panel.getAttribute("tabindex")).toBe("0");

    flush(() => fireEvent.click(tabs[1] as Element));
    expect(value()).toBe("Threads");
    expect(tabs[1]?.getAttribute("aria-selected")).toBe("true");
    expect(tabs.map((tab) => tab.getAttribute("tabindex"))).toEqual(["-1", "0", "-1"]);
    expect(view.container.querySelector('[role="tabpanel"]')?.id).toBe("panel-Threads");
    expect(panel.getAttribute("aria-labelledby")).toBe("tab-Threads");
  });

  it("walks Tab primitives with the bar's arrow keys and skips a disabled tab", () => {
    const [value, setValue] = createSignal<(typeof TABS)[number]>("Stream");
    const view = render(() => (
      <TabBar label="Group view">
        {TABS.map((name) => (
          <Tab
            selected={value() === name}
            disabled={name === "Threads"}
            onClick={() => setValue(name)}
          >
            {name}
          </Tab>
        ))}
      </TabBar>
    ));
    const stream = view.getByText("Stream");
    stream.focus();
    key("ArrowRight");
    expect(value()).toBe("Canvas");
    expect(document.activeElement?.textContent).toBe("Canvas");
    key("ArrowLeft");
    expect(value()).toBe("Stream");
    key("End");
    expect(value()).toBe("Canvas");
    key("Home");
    expect(value()).toBe("Stream");
  });
});
