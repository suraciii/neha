import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { setLocale } from "@/shared/i18n";
import {
  closeShortcutLayer,
  isModalOpen,
  modalStackDepth,
  shortcutLayerCount,
} from "@/shared/lib/interaction";
import DialogShell from "./DialogShell";

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
});

describe("DialogShell", () => {
  it("puts Cancel before the primary action and closes on Escape", () => {
    const onClose = vi.fn();
    const cancel = vi.fn();
    const confirm = vi.fn();
    const before = shortcutLayerCount();
    render(() => (
      <DialogShell
        title="Create a Group"
        closeLabel="Close"
        size="md"
        onClose={onClose}
        footer={{
          cancel: { label: "Cancel", onClick: cancel },
          confirm: { label: "Create Group", onClick: confirm },
        }}
      >
        <p>Body</p>
      </DialogShell>
    ));
    const foot = document.querySelector<HTMLElement>(".dialog__foot");
    if (!foot) throw new Error("no dialog foot");
    const labels = [...foot.querySelectorAll("button")].map((one) => one.textContent);
    expect(labels).toEqual(["Cancel", "Create Group"]);
    expect(document.querySelector(".dialog")?.className).toContain("dialog--md");

    // Escape closes the top shortcut layer, which the dialog registered.
    expect(shortcutLayerCount()).toBe(before + 1);
    closeShortcutLayer();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("leaves the corner Close out for a surface that brings its own, and still closes on Escape", () => {
    const onClose = vi.fn();
    render(() => (
      <DialogShell
        ariaLabel="Search"
        closeLabel="Close search"
        hideClose
        headerContent={() => <input type="text" aria-label="Search" />}
        headerActions={<button type="button">Cancel</button>}
        rawBody
        onClose={onClose}
      >
        <p>Body</p>
      </DialogShell>
    ));
    expect(document.querySelector(".dialog__close")).toBeNull();
    expect(document.querySelectorAll(".dialog__head button")).toHaveLength(1);

    closeShortcutLayer();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("expands an expandable dialog without changing its role or labels", () => {
    const onClose = vi.fn();
    const view = render(() => (
      <DialogShell
        title="Inspect"
        closeLabel="Close"
        expandable
        expandLabel="Expand preview"
        collapseLabel="Collapse preview"
        onClose={onClose}
      >
        <p>Body</p>
      </DialogShell>
    ));
    const dialog = document.querySelector<HTMLElement>(".dialog");
    if (!dialog) throw new Error("no dialog");
    const toggle = document.querySelector<HTMLButtonElement>(".dialog__expand");
    if (!toggle) throw new Error("no expand control");
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.getAttribute("aria-label")).toBe("Expand preview");
    expect(dialog.className).not.toContain("dialog--expanded");

    flush(() => fireEvent.click(toggle));
    expect(dialog.className).toContain("dialog--expanded");
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(toggle.getAttribute("aria-label")).toBe("Collapse preview");
    // Expanding changes the geometry class only: the dialog role stays put.
    expect(dialog.getAttribute("role")).toBe("dialog");

    // A close request drops the expansion even while the shell stays mounted.
    const closeButton = document.querySelector<HTMLButtonElement>(".dialog__close");
    if (!closeButton) throw new Error("no close control");
    flush(() => fireEvent.click(closeButton));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(dialog.className).not.toContain("dialog--expanded");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");

    flush(() => fireEvent.click(toggle));
    expect(dialog.className).toContain("dialog--expanded");
    flush(() => fireEvent.click(toggle));
    expect(dialog.className).not.toContain("dialog--expanded");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    view.unmount();
  });

  it("omits the expand control unless asked and reopens collapsed", () => {
    const plain = render(() => (
      <DialogShell title="Plain" closeLabel="Close" onClose={() => undefined}>
        <p>Body</p>
      </DialogShell>
    ));
    expect(document.querySelector(".dialog__expand")).toBeNull();
    plain.unmount();

    const first = render(() => (
      <DialogShell title="Inspect" closeLabel="Close" expandable onClose={() => undefined}>
        <p>Body</p>
      </DialogShell>
    ));
    const toggle = document.querySelector<HTMLButtonElement>(".dialog__expand");
    if (!toggle) throw new Error("no expand control");
    // Neutral fallbacks stand in when a caller passes no labels.
    expect(toggle.getAttribute("aria-label")).toBe("Expand dialog");
    flush(() => fireEvent.click(toggle));
    expect(document.querySelector(".dialog")?.className).toContain("dialog--expanded");
    first.unmount();

    render(() => (
      <DialogShell title="Inspect" closeLabel="Close" expandable onClose={() => undefined}>
        <p>Body</p>
      </DialogShell>
    ));
    expect(document.querySelector(".dialog__expand")?.getAttribute("aria-expanded")).toBe("false");
    expect(document.querySelector(".dialog")?.className).not.toContain("dialog--expanded");
  });

  it("localizes the default expand and collapse labels", () => {
    try {
      flush(() => setLocale("zh-CN"));
      render(() => (
        <DialogShell title="检查" closeLabel="关闭" expandable onClose={() => undefined}>
          <p>Body</p>
        </DialogShell>
      ));
      const toggle = document.querySelector<HTMLButtonElement>(".dialog__expand");
      if (!toggle) throw new Error("no expand control");
      expect(toggle.getAttribute("aria-label")).toBe("展开面板");
      flush(() => fireEvent.click(toggle));
      expect(toggle.getAttribute("aria-label")).toBe("收起面板");
      expect(toggle.getAttribute("aria-expanded")).toBe("true");
    } finally {
      flush(() => setLocale("en-US"));
    }
  });

  it("takes the keyboard inside the dialog and gives it back to the opener", async () => {
    const opener = document.createElement("button");
    opener.textContent = "Open";
    document.body.append(opener);
    opener.focus();
    const view = render(() => (
      <DialogShell title="Focus" closeLabel="Close" onClose={() => undefined}>
        <p>Body</p>
      </DialogShell>
    ));
    await waitFor(() => {
      const dialog = document.querySelector<HTMLElement>(".dialog");
      expect(dialog?.contains(document.activeElement)).toBe(true);
    });
    view.unmount();
    expect(document.activeElement).toBe(opener);
  });

  it("refuses Escape while busy without letting the next press fall through", () => {
    const onClose = vi.fn();
    const [busy, setBusy] = createSignal(true);
    render(() => (
      <DialogShell title="Create" closeLabel="Close" onClose={onClose} busy={busy()}>
        <p>Body</p>
      </DialogShell>
    ));
    const before = shortcutLayerCount();
    closeShortcutLayer();
    expect(onClose).not.toHaveBeenCalled();
    // The refusal put the dialog back on top, so the layer count is intact.
    expect(shortcutLayerCount()).toBe(before);
    setBusy(false);
    flush();
    closeShortcutLayer();
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("offers a large reading size and names itself from a heading in the body", () => {
    const onClose = vi.fn();
    render(() => (
      <DialogShell
        size="lg"
        labelledBy="task-heading"
        title="Fallback"
        closeLabel="Close"
        headerContent={() => null}
        onClose={onClose}
      >
        <h1 id="task-heading">Print hello</h1>
      </DialogShell>
    ));
    const dialog = document.querySelector<HTMLElement>(".dialog");
    if (!dialog) throw new Error("no dialog");
    expect(dialog.className).toContain("dialog--lg");
    expect(dialog.getAttribute("aria-labelledby")).toBe("task-heading");
    expect(dialog.getAttribute("aria-label")).toBeNull();
  });

  it("offers a wide management surface size", () => {
    render(() => (
      <DialogShell size="wide" title="Library" closeLabel="Close" onClose={() => undefined}>
        <p>Body</p>
      </DialogShell>
    ));
    expect(document.querySelector(".dialog")?.className).toContain("dialog--wide");
  });

  it("lets the caller keep the dialog open on a scrim press", () => {
    const onClose = vi.fn();
    let allow = false;
    render(() => (
      <DialogShell title="Task" closeLabel="Close" onClose={onClose} onBackdrop={() => allow}>
        <p>Body</p>
      </DialogShell>
    ));
    const layer = document.querySelector<HTMLElement>(".dialog-layer");
    if (!layer) throw new Error("no dialog layer");
    flush(() => fireEvent.pointerDown(layer));
    expect(onClose).not.toHaveBeenCalled();
    allow = true;
    flush(() => fireEvent.pointerDown(layer));
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("updates sibling inertness when inertSiblings toggles and releases it before restoring focus", async () => {
    const behind = document.createElement("button");
    behind.textContent = "Behind";
    document.body.append(behind);
    behind.focus();
    const [inert, setInert] = createSignal(true);
    const view = render(() => (
      <DialogShell title="Modal" closeLabel="Close" inertSiblings={inert()} onClose={() => {}}>
        <p>Body</p>
      </DialogShell>
    ));
    await waitFor(() => expect(behind.inert).toBe(true));

    flush(() => setInert(false));
    expect(behind.inert).toBe(false);

    flush(() => setInert(true));
    expect(behind.inert).toBe(true);

    view.unmount();
    expect(behind.inert).toBe(false);
    expect(document.activeElement).toBe(behind);
  });

  it("tracks nested modal layers and releases each one on unmount", () => {
    const [open, setOpen] = createSignal<"none" | "one" | "two">("one");
    const view = render(() => (
      <>
        <Show when={open() !== "none"}>
          <DialogShell title="First" closeLabel="Close" onClose={() => {}}>
            <p>First</p>
          </DialogShell>
        </Show>
        <Show when={open() === "two"}>
          <DialogShell title="Second" closeLabel="Close" onClose={() => {}}>
            <p>Second</p>
          </DialogShell>
        </Show>
      </>
    ));
    expect(modalStackDepth()).toBe(1);
    expect(isModalOpen()).toBe(true);

    flush(() => setOpen("two"));
    expect(modalStackDepth()).toBe(2);

    // Closing the top layer leaves the lower one covering the stream.
    flush(() => setOpen("one"));
    expect(modalStackDepth()).toBe(1);
    expect(isModalOpen()).toBe(true);

    flush(() => setOpen("none"));
    expect(modalStackDepth()).toBe(0);
    expect(isModalOpen()).toBe(false);
    view.unmount();
    expect(modalStackDepth()).toBe(0);
  });
});
