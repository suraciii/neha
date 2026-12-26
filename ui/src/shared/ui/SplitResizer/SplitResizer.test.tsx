import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import SplitResizer from "./SplitResizer";

afterEach(() => cleanup());

function pointer(type: string, clientX: number, pointerId = 1): MouseEvent {
  const event = new MouseEvent(type, {
    bubbles: true,
    cancelable: true,
    clientX,
    button: 0,
  });
  Object.defineProperty(event, "pointerId", { value: pointerId });
  Object.defineProperty(event, "isPrimary", { value: true });
  return event;
}

describe("SplitResizer", () => {
  it("drags an end-edge pane wider/narrower, supports double-click reset, and closes past dismiss threshold", () => {
    const onCommit = vi.fn();
    const onReset = vi.fn();
    const onClose = vi.fn();
    const [width, setWidth] = createSignal(480);
    const [closing, setClosing] = createSignal(false);

    const view = render(() => (
      <SplitResizer
        edge="end"
        mode="seam"
        label="Thread width"
        hint="Drag to resize"
        controls="thread-pane"
        width={width}
        min={() => 340}
        max={() => 680}
        onPreview={(raw) => {
          if (raw === null) {
            setClosing(false);
            return;
          }
          setClosing(raw < 260);
          setWidth(Math.max(340, Math.min(680, raw)));
        }}
        onCommit={(next) => {
          setWidth(next);
          onCommit(next);
        }}
        onReset={() => {
          setWidth(480);
          onReset();
        }}
        willClose={closing}
        onClose={onClose}
      />
    ));
    flush();

    const sep = view.getByRole("separator", { name: "Thread width" });
    expect(sep.getAttribute("aria-controls")).toBe("thread-pane");
    expect(sep.getAttribute("aria-valuenow")).toBe("480");

    // Drag left by 60px widens an end-edge pane from 480 -> 540.
    flush(() => sep.dispatchEvent(pointer("pointerdown", 600, 1)));
    flush(() => sep.dispatchEvent(pointer("pointermove", 540, 1)));
    flush(() => sep.dispatchEvent(pointer("pointerup", 540, 1)));
    expect(onCommit).toHaveBeenCalledWith(540);
    expect(sep.getAttribute("aria-valuenow")).toBe("540");

    // Double-click resets.
    flush(() => fireEvent.dblClick(sep));
    expect(onReset).toHaveBeenCalledTimes(1);
    expect(sep.getAttribute("aria-valuenow")).toBe("480");

    // Drag right past dismiss threshold closes on release.
    flush(() => sep.dispatchEvent(pointer("pointerdown", 600, 2)));
    flush(() => sep.dispatchEvent(pointer("pointermove", 860, 2)));
    flush(() => sep.dispatchEvent(pointer("pointerup", 860, 2)));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("supports keyboard stepping, Home/End, Enter reset, and ArrowRight close at minimum", () => {
    const onCommit = vi.fn();
    const onReset = vi.fn();
    const onClose = vi.fn();
    const [width, setWidth] = createSignal(400);

    const view = render(() => (
      <SplitResizer
        edge="end"
        mode="seam"
        label="Page width"
        width={width}
        min={() => 340}
        max={() => 640}
        onPreview={() => {}}
        onCommit={(next) => {
          setWidth(next);
          onCommit(next);
        }}
        onReset={onReset}
        onClose={onClose}
      />
    ));
    flush();

    const sep = view.getByRole("separator", { name: "Page width" });
    flush(() => fireEvent.keyDown(sep, { key: "ArrowLeft" }));
    expect(onCommit).toHaveBeenLastCalledWith(408);

    flush(() => fireEvent.keyDown(sep, { key: "ArrowLeft", shiftKey: true }));
    expect(onCommit).toHaveBeenLastCalledWith(440);

    flush(() => fireEvent.keyDown(sep, { key: "End" }));
    expect(onCommit).toHaveBeenLastCalledWith(640);

    flush(() => fireEvent.keyDown(sep, { key: "Home" }));
    expect(onCommit).toHaveBeenLastCalledWith(340);

    flush(() => fireEvent.keyDown(sep, { key: "ArrowRight" }));
    expect(onClose).toHaveBeenCalledTimes(1);

    flush(() => fireEvent.keyDown(sep, { key: "Enter" }));
    expect(onReset).toHaveBeenCalledTimes(1);
  });

  it("cancels an in-flight drag on Escape, window blur, or unmount and clears body cursor lock", () => {
    const onPreview = vi.fn();
    const onCommit = vi.fn();
    const [width] = createSignal(440);

    const view = render(() => (
      <SplitResizer
        edge="end"
        mode="seam"
        label="Thread width"
        width={width}
        min={() => 340}
        max={() => 640}
        onPreview={onPreview}
        onCommit={onCommit}
        onReset={() => {}}
      />
    ));
    flush();

    const sep = view.getByRole("separator", { name: "Thread width" });

    // Escape cancels the drag without committing.
    flush(() => sep.dispatchEvent(pointer("pointerdown", 600, 1)));
    flush(() => sep.dispatchEvent(pointer("pointermove", 540, 1)));
    expect(document.body.classList.contains("pane-resizer-sizing")).toBe(true);
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    expect(document.body.classList.contains("pane-resizer-sizing")).toBe(false);
    expect(onCommit).not.toHaveBeenCalled();
    expect(onPreview).toHaveBeenLastCalledWith(null);

    // Window blur cancels the drag without committing.
    flush(() => sep.dispatchEvent(pointer("pointerdown", 600, 2)));
    flush(() => sep.dispatchEvent(pointer("pointermove", 520, 2)));
    expect(document.body.classList.contains("pane-resizer-sizing")).toBe(true);
    flush(() => window.dispatchEvent(new Event("blur")));
    expect(document.body.classList.contains("pane-resizer-sizing")).toBe(false);
    expect(onCommit).not.toHaveBeenCalled();
    expect(onPreview).toHaveBeenLastCalledWith(null);

    // Unmounting mid-drag clears body cursor lock and preview.
    flush(() => sep.dispatchEvent(pointer("pointerdown", 600, 3)));
    flush(() => sep.dispatchEvent(pointer("pointermove", 510, 3)));
    expect(document.body.classList.contains("pane-resizer-sizing")).toBe(true);
    view.unmount();
    expect(document.body.classList.contains("pane-resizer-sizing")).toBe(false);
    expect(onCommit).not.toHaveBeenCalled();
    expect(onPreview).toHaveBeenLastCalledWith(null);
  });
});
