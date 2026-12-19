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
  const onManualAdd = vi.fn();
  const onBack = vi.fn();
  const onClose = vi.fn();
  const props = {
    title: "Plugins",
    nested: false,
    added: false,
    mobile: false,
    onManualAdd,
    onBack,
    onClose,
    ...overrides,
  };
  const view = render(() => (
    <LibraryFrame {...props}>
      <p>Body</p>
    </LibraryFrame>
  ));
  return { view, onManualAdd, onBack, onClose };
}

describe("LibraryFrame", () => {
  it("uses the shared DialogShell with the Plugins hooks and expand control", () => {
    const { view } = renderFrame();
    const dialog = document.querySelector<HTMLElement>(".dialog");
    if (!dialog) throw new Error("no dialog");
    expect(dialog.className).toContain("dialog--lg");
    expect(dialog.className).toContain("library-frame");
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(document.querySelector(".library__head h1")?.textContent).toBe("Plugins");
    expect(document.querySelector("[data-plugins-close]")).toBeTruthy();
    const resize = document.querySelector<HTMLButtonElement>("[data-plugins-resize]");
    if (!resize) throw new Error("no resize control");
    flush(() => fireEvent.click(resize));
    expect(dialog.className).toContain("dialog--expanded");
    // Expanding is geometry only: the dialog keeps its modal semantics.
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    view.unmount();
  });

  it("shows Back for a nested view and steps back on Escape before closing", () => {
    const [nested, setNested] = createSignal(true);
    const onBack = vi.fn(() => setNested(false));
    const onClose = vi.fn();
    const view = render(() => (
      <LibraryFrame
        title="Plugins"
        nested={nested()}
        added={false}
        mobile={false}
        onManualAdd={() => undefined}
        onBack={onBack}
        onClose={onClose}
      >
        <p>Body</p>
      </LibraryFrame>
    ));
    expect(document.querySelector("[data-plugins-back]")).toBeTruthy();
    expect(document.querySelector("[data-plugins-manual-add]")).toBeNull();
    expect(flush(() => closeShortcutLayer())).toBe(true);
    expect(onBack).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
    // The same surface still owns the next Escape after a step back.
    expect(flush(() => closeShortcutLayer())).toBe(true);
    expect(onClose).toHaveBeenCalledTimes(1);
    view.unmount();
  });

  it("shows the Added controls only on the Added list and keeps mobile a sheet", () => {
    const first = renderFrame({ added: true });
    expect(document.querySelector("[data-plugins-back]")).toBeTruthy();
    expect(document.querySelector("[data-plugins-manual-add]")).toBeTruthy();
    first.view.unmount();

    const second = renderFrame({ added: true, nested: true });
    expect(document.querySelector("[data-plugins-manual-add]")).toBeNull();
    second.view.unmount();

    const third = renderFrame({ mobile: true });
    expect(document.querySelector("[data-plugins-back]")).toBeNull();
    expect(document.querySelector("[data-plugins-close]")).toBeTruthy();
    expect(document.querySelector("[data-plugins-resize]")).toBeNull();
    third.view.unmount();

    const fourth = renderFrame({ mobile: true, nested: true });
    expect(document.querySelector("[data-plugins-back]")).toBeTruthy();
    fourth.view.unmount();
  });
});
