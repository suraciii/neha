import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { closeShortcutLayer } from "@/shared/lib/interaction";
import LibraryFrame from "./LibraryFrame";

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
});

function renderFrame(overrides: Partial<Parameters<typeof LibraryFrame>[0]> = {}) {
  const onBack = vi.fn();
  const onClose = vi.fn();
  const scrollRef = vi.fn();
  const props = {
    title: "Plugins",
    heading: "Plugins",
    mobile: false,
    onBack,
    onClose,
    scrollRef,
    ...overrides,
  };
  const view = render(() => (
    <LibraryFrame {...props}>
      <p>Body</p>
    </LibraryFrame>
  ));
  return { view, onBack, onClose, scrollRef };
}

describe("LibraryFrame", () => {
  it("uses the shared DialogShell with the Plugins hooks, account title, and expand control", () => {
    const { view, scrollRef } = renderFrame();
    const dialog = document.querySelector<HTMLElement>(".dialog");
    if (!dialog) throw new Error("no dialog");
    expect(dialog.className).toContain("dialog--wide");
    expect(dialog.className).toContain("library-frame");
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(document.querySelector(".library__head h1")?.textContent).toBe("Plugins");
    expect(document.querySelector("[data-plugins-close]")).toBeTruthy();
    expect(scrollRef).toHaveBeenCalled();
    const resize = document.querySelector<HTMLButtonElement>("[data-plugins-resize]");
    if (!resize) throw new Error("no resize control");
    flush(() => fireEvent.click(resize));
    expect(dialog.className).toContain("dialog--expanded");
    // Expanding is geometry only: the dialog keeps its modal semantics.
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    view.unmount();
  });

  it("shows the parent Back on a drill-down and lets Escape step back before closing", () => {
    const [nested, setNested] = createSignal(true);
    const onBack = vi.fn(() => setNested(false));
    const onClose = vi.fn();
    const view = render(() => (
      <LibraryFrame
        title="Reports"
        backLabel={nested() ? "Plugins" : undefined}
        heading={nested() ? undefined : "Reports"}
        nested={nested()}
        mobile={false}
        onBack={onBack}
        onEscape={() => {
          if (nested()) {
            onBack();
            return false;
          }
          return true;
        }}
        onClose={onClose}
      >
        <p>Body</p>
      </LibraryFrame>
    ));
    const back = document.querySelector<HTMLButtonElement>("[data-plugins-back]");
    if (!back) throw new Error("no back control");
    expect(back.textContent).toBe("Plugins");
    expect(back.getAttribute("aria-label")).toBe("Plugins");
    expect(document.querySelector(".library__head h1")).toBeNull();
    flush(() => closeShortcutLayer());
    expect(onBack).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
    // The same surface still owns the next Escape after a step back.
    expect(flush(() => closeShortcutLayer())).toBe(true);
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it("puts the caller's More actions beside close and keeps phone as a sheet", () => {
    const first = renderFrame({
      menu: {
        label: "More actions",
        items: [{ label: "Manual add", onSelect: () => undefined }],
      },
    });
    expect(document.querySelector("[data-plugins-more]")).toBeTruthy();
    expect(document.querySelector("[data-plugins-resize]")).toBeTruthy();
    first.view.unmount();

    const second = renderFrame({ mobile: true, heading: "Plugins" });
    expect(document.querySelector("[data-plugins-back]")).toBeNull();
    expect(document.querySelector("[data-plugins-close]")).toBeTruthy();
    expect(document.querySelector("[data-plugins-resize]")).toBeNull();
    second.view.unmount();
  });
});
