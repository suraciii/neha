import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  closeShortcutLayer,
  DM_FINE_POINTER_QUERY,
  DM_READ_WIDTH_STORAGE_KEY,
  dmReadWidthPreference,
  dmReadWidthPreview,
  forgetShortcutLayers,
  refreshDmReadWidthPreference,
  reportDmReadWidthLayout,
  shortcutLayerCount,
} from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import ChatWidthRow from "./ChatWidthRow";

function act<T>(fn: () => T): T {
  let result!: T;
  flush(() => {
    result = fn();
  });
  return result;
}

function resetStore(): void {
  localStorage.clear();
  act(() => {
    refreshDmReadWidthPreference();
    reportDmReadWidthLayout({ paneWidth: 0, flowWidth: 0 });
  });
}

function layout(paneWidth: number, flowWidth = paneWidth - 48): void {
  act(() => reportDmReadWidthLayout({ paneWidth, flowWidth }));
}

function mountRow(
  options: {
    width?: number;
    fine?: boolean;
    paneWidth?: number;
    flowWidth?: number;
    shown?: () => boolean;
  } = {},
) {
  const viewport = stubMatchMedia({
    width: options.width ?? 1440,
    queries: { [DM_FINE_POINTER_QUERY]: options.fine ?? true },
  });
  if (options.paneWidth !== undefined) {
    layout(options.paneWidth, options.flowWidth);
  }
  const view = render(() => <ChatWidthRow shown={options.shown?.()} />);
  const summary = () =>
    view.queryByText("Chat width", { exact: true })?.closest<HTMLElement>("summary") ?? null;
  const input = () => view.queryByRole<HTMLInputElement>("spinbutton", { name: "Chat width" });
  const status = () => view.queryByRole<HTMLElement>("status");
  const open = async () => {
    const trigger = summary();
    if (!trigger) throw new Error("no Chat width summary");
    act(() => fireEvent.click(trigger));
    expect(input()).toBeTruthy();
    if (!input()?.disabled) {
      await waitFor(() => expect(document.activeElement).toBe(input()));
    }
  };
  return { view, viewport, summary, input, status, open };
}

beforeEach(() => {
  resetStore();
  forgetShortcutLayers();
});

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  vi.restoreAllMocks();
  resetStore();
});

describe("ChatWidthRow", () => {
  it("starts collapsed and exposes the field, range, help, and actions when opened", async () => {
    const mounted = mountRow({ paneWidth: 1124 });
    const summary = mounted.summary()!;
    expect(summary.getAttribute("aria-expanded")).toBe("false");
    expect(summary.textContent).toContain("Chat width");
    expect(summary.textContent).toContain("Auto");
    expect(mounted.input()).toBeNull();

    await mounted.open();
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    const input = mounted.input()!;
    expect(input.value).toBe("720");
    expect(input.min).toBe("640");
    expect(input.max).toBe("996");
    expect(input.step).toBe("1");
    expect(mounted.view.container.textContent).toContain(
      "All private chats on this device. Automatic width here is 720 px.",
    );
    expect(mounted.view.container.textContent).toContain("Available here: 640–996 px");
    expect(mounted.view.container.textContent).toContain(
      "Move the pointer just outside either edge of the conversation.",
    );
    expect(mounted.view.getByRole("button", { name: "Narrower" })).toBeTruthy();
    expect(mounted.view.getByRole("button", { name: "Wider" })).toBeTruthy();
    expect(
      mounted.view.getByRole<HTMLButtonElement>("button", { name: "Reset to default" }).disabled,
    ).toBe(true);
    expect(mounted.view.getByRole("button", { name: "Cancel" })).toBeTruthy();
    expect(mounted.view.getByRole("button", { name: "Done" })).toBeTruthy();
    expect(input.getAttribute("aria-invalid")).not.toBe("true");
  });

  it("steps by 32, clamps at the bounds, previews valid integers, and reports invalid drafts", async () => {
    const mounted = mountRow({ paneWidth: 1124 });
    await mounted.open();
    const input = mounted.input()!;
    const wider = mounted.view.getByRole<HTMLButtonElement>("button", { name: "Wider" });
    const narrower = mounted.view.getByRole<HTMLButtonElement>("button", { name: "Narrower" });

    act(() => fireEvent.click(wider));
    expect(input.value).toBe("752");
    expect(dmReadWidthPreview()).toBe(752);
    act(() => fireEvent.click(wider));
    expect(input.value).toBe("784");
    expect(dmReadWidthPreview()).toBe(784);
    act(() => fireEvent.click(narrower));
    expect(input.value).toBe("752");
    expect(dmReadWidthPreview()).toBe(752);

    act(() => fireEvent.input(input, { target: { value: "990" } }));
    expect(dmReadWidthPreview()).toBe(990);
    act(() => fireEvent.click(wider));
    expect(input.value).toBe("996");
    expect(dmReadWidthPreview()).toBe(996);
    expect(wider.disabled).toBe(true);

    act(() => fireEvent.input(input, { target: { value: "640" } }));
    expect(dmReadWidthPreview()).toBe(640);
    expect(narrower.disabled).toBe(true);

    act(() => fireEvent.input(input, { target: { value: "639" } }));
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(mounted.view.getByRole("alert").textContent).toBe(
      "Enter a whole number between 640 and 996.",
    );
    expect(mounted.view.getByRole<HTMLButtonElement>("button", { name: "Done" }).disabled).toBe(
      true,
    );
    expect(dmReadWidthPreference()).toBeNull();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();

    // A step from an invalid draft recovers from the last valid preview
    // (640 + 32 = 672), not from the out-of-range draft text.
    act(() => fireEvent.click(wider));
    expect(input.value).toBe("672");
    expect(input.getAttribute("aria-invalid")).not.toBe("true");
    expect(mounted.view.queryByRole("alert")).toBeNull();
    expect(dmReadWidthPreview()).toBe(672);

    act(() => fireEvent.input(input, { target: { value: "1000" } }));
    expect(mounted.view.getByRole("alert").textContent).toContain("640 and 996");
    act(() => fireEvent.input(input, { target: { value: "" } }));
    expect(mounted.view.getByRole("alert")).toBeTruthy();
    expect(mounted.view.getByRole<HTMLButtonElement>("button", { name: "Done" }).disabled).toBe(
      true,
    );
  });

  it("commits only on Done when the value changed, and never stores the automatic width", async () => {
    const mounted = mountRow({ paneWidth: 1124 });
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    await mounted.open();
    act(() => fireEvent.input(mounted.input()!, { target: { value: "900" } }));
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Done" })));
    expect(dmReadWidthPreference()).toBe(900);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("900");
    expect(dmReadWidthPreview()).toBeNull();
    expect(mounted.input()).toBeNull();
    expect(mounted.summary()?.textContent).toContain("900 px");
    expect(setItem).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(document.activeElement).toBe(mounted.summary()));

    setItem.mockClear();
    await mounted.open();
    expect(mounted.input()!.value).toBe("900");
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Done" })));
    expect(setItem).not.toHaveBeenCalled();
    expect(dmReadWidthPreference()).toBe(900);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("900");
    await waitFor(() => expect(document.activeElement).toBe(mounted.summary()));

    cleanup();
    resetStore();
    const auto = mountRow({ paneWidth: 1124 });
    const writes = vi.spyOn(Storage.prototype, "setItem");
    await auto.open();
    // Leaving the automatic value untouched must not persist it as a preference.
    act(() => fireEvent.click(auto.view.getByRole("button", { name: "Done" })));
    expect(writes).not.toHaveBeenCalled();
    expect(dmReadWidthPreference()).toBeNull();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();

    await auto.open();
    act(() => fireEvent.input(auto.input()!, { target: { value: "720" } }));
    act(() => fireEvent.click(auto.view.getByRole("button", { name: "Done" })));
    expect(writes).not.toHaveBeenCalled();
    expect(dmReadWidthPreference()).toBeNull();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
  });

  it("explains a window-clamped preference, keeps its stored value, and restores default by deletion", async () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "1024");
    act(() => refreshDmReadWidthPreference());
    const mounted = mountRow({ paneWidth: 736, flowWidth: 688 });
    expect(mounted.summary()?.textContent).toContain("1024 px");
    await mounted.open();
    const input = mounted.input()!;
    expect(input.value).toBe("688");
    expect(input.max).toBe("688");
    expect(mounted.view.container.textContent).toContain(
      "Saved: 1024 px. This pane fits 688 px. Widen it to restore your choice.",
    );
    expect(mounted.view.container.textContent).toContain("Available here: 640–688 px");
    expect(mounted.view.container.textContent).toContain("Messages adapt to smaller windows.");

    // Previewing another value must not rewrite the saved-vs-shown explanation.
    act(() => fireEvent.input(input, { target: { value: "650" } }));
    expect(dmReadWidthPreview()).toBe(650);
    expect(mounted.view.container.textContent).toContain(
      "Saved: 1024 px. This pane fits 688 px. Widen it to restore your choice.",
    );

    // Done without changing the displayed 688 keeps the remembered 1024.
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Cancel" })));
    await mounted.open();
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Done" })));
    expect(dmReadWidthPreference()).toBe(1024);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("1024");

    await mounted.open();
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Reset to default" })));
    expect(dmReadWidthPreference()).toBeNull();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(dmReadWidthPreview()).toBeNull();
    expect(mounted.summary()?.textContent).toContain("Auto");
    expect(mounted.status()?.textContent).toBe("Automatic width restored.");
    await waitFor(() => expect(document.activeElement).toBe(mounted.summary()));
  });

  it("allows clearing a stored preference when the window cannot resize, but no Done change", async () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "1024");
    act(() => refreshDmReadWidthPreference());
    const mounted = mountRow({ paneWidth: 613, flowWidth: 565 });
    await mounted.open();
    const input = mounted.input()!;
    expect(input.value).toBe("565");
    expect(input.disabled).toBe(true);
    expect(mounted.view.getByRole<HTMLButtonElement>("button", { name: "Wider" }).disabled).toBe(
      true,
    );
    expect(mounted.view.getByRole<HTMLButtonElement>("button", { name: "Narrower" }).disabled).toBe(
      true,
    );
    expect(mounted.view.container.textContent).toContain(
      "Saved: 1024 px. This pane fits 565 px. Widen it to restore your choice.",
    );
    expect(mounted.view.container.textContent).toContain("Widen the window to resize.");

    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Done" })));
    expect(dmReadWidthPreference()).toBe(1024);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("1024");

    await mounted.open();
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Reset to default" })));
    expect(dmReadWidthPreference()).toBeNull();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(mounted.status()?.textContent).toBe("Automatic width restored.");
  });

  it("rolls back a draft on Cancel, Escape, storage changes, and unmount, returning focus", async () => {
    const mounted = mountRow({ paneWidth: 1124 });
    await mounted.open();
    act(() => fireEvent.input(mounted.input()!, { target: { value: "900" } }));
    expect(dmReadWidthPreview()).toBe(900);
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Cancel" })));
    expect(dmReadWidthPreview()).toBeNull();
    expect(dmReadWidthPreference()).toBeNull();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(mounted.input()).toBeNull();
    expect(mounted.summary()?.textContent).toContain("Auto");
    await waitFor(() => expect(document.activeElement).toBe(mounted.summary()));

    await mounted.open();
    act(() => fireEvent.input(mounted.input()!, { target: { value: "900" } }));
    act(() => expect(closeShortcutLayer()).toBe(true));
    expect(dmReadWidthPreview()).toBeNull();
    expect(mounted.input()).toBeNull();
    expect(mounted.summary()?.textContent).toContain("Auto");
    await waitFor(() => expect(document.activeElement).toBe(mounted.summary()));

    await mounted.open();
    act(() => fireEvent.input(mounted.input()!, { target: { value: "900" } }));
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "880");
    act(() =>
      window.dispatchEvent(
        new StorageEvent("storage", {
          key: DM_READ_WIDTH_STORAGE_KEY,
          newValue: "880",
          storageArea: localStorage,
        }),
      ),
    );
    expect(dmReadWidthPreference()).toBe(880);
    expect(dmReadWidthPreview()).toBeNull();
    expect(mounted.input()).toBeNull();
    expect(mounted.summary()?.textContent).toContain("880 px");
    await waitFor(() => expect(document.activeElement).toBe(mounted.summary()));

    await mounted.open();
    act(() => fireEvent.input(mounted.input()!, { target: { value: "930" } }));
    expect(dmReadWidthPreview()).toBe(930);
    act(() => cleanup());
    expect(dmReadWidthPreview()).toBeNull();
    expect(dmReadWidthPreference()).toBe(880);
  });

  it("announces a denied save and keeps the width for this visit", async () => {
    const mounted = mountRow({ paneWidth: 1124 });
    vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("storage denied");
    });
    await mounted.open();
    act(() => fireEvent.input(mounted.input()!, { target: { value: "900" } }));
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Done" })));
    expect(dmReadWidthPreference()).toBe(900);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(mounted.summary()?.textContent).toContain("900 px");
    expect(mounted.status()?.textContent).toBe("Width applies only to this visit.");
    await waitFor(() => expect(document.activeElement).toBe(mounted.summary()));
  });

  it("shows the narrow help on coarse pointers and hides the row at phone widths", async () => {
    const coarse = mountRow({ paneWidth: 1124, fine: false });
    await coarse.open();
    expect(coarse.view.container.textContent).toContain("Messages adapt to smaller windows.");
    expect(coarse.view.container.textContent).not.toContain("Move the pointer just outside");
    cleanup();

    resetStore();
    const mounted = mountRow({ paneWidth: 1124 });
    expect(mounted.summary()).toBeTruthy();
    act(() => mounted.viewport.setWidth(900));
    expect(mounted.summary()).toBeNull();
    expect(mounted.view.queryByRole("spinbutton", { name: "Chat width" })).toBeNull();
    act(() => mounted.viewport.setWidth(390));
    expect(mounted.summary()).toBeNull();
    act(() => mounted.viewport.setWidth(901));
    expect(mounted.summary()).toBeTruthy();
  });

  it("rolls back an open draft when the viewport becomes narrow", async () => {
    const mounted = mountRow({ paneWidth: 1124 });
    await mounted.open();
    act(() => fireEvent.input(mounted.input()!, { target: { value: "900" } }));
    expect(dmReadWidthPreview()).toBe(900);
    act(() => mounted.viewport.setWidth(390));
    expect(dmReadWidthPreview()).toBeNull();
    expect(mounted.summary()).toBeNull();
    act(() => mounted.viewport.setWidth(1440));
    expect(mounted.summary()?.textContent).toContain("Auto");
  });

  it("edits the device preference against 640–1024 without a preview when no private chat is measured", async () => {
    const mounted = mountRow();
    expect(mounted.summary()?.textContent).toContain("Auto");
    await mounted.open();
    const input = mounted.input()!;
    expect(input.disabled).toBe(false);
    expect(input.value).toBe("720");
    expect(input.min).toBe("640");
    expect(input.max).toBe("1024");
    expect(mounted.view.container.textContent).toContain(
      "Open a private chat to preview the width.",
    );
    expect(mounted.view.container.textContent).toContain("Available here: 640–1024 px");
    expect(mounted.view.container.textContent).not.toContain("current automatic width");
    expect(mounted.view.container.textContent).not.toContain("Widen the window to resize.");
    expect(mounted.view.container.textContent).toContain("Messages adapt to smaller windows.");
    expect(mounted.view.container.querySelector("form")?.hasAttribute("novalidate")).toBe(true);

    act(() => fireEvent.input(input, { target: { value: "900" } }));
    expect(dmReadWidthPreview()).toBeNull();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Done" })));
    expect(dmReadWidthPreference()).toBe(900);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("900");
    expect(mounted.summary()?.textContent).toContain("900 px");
    expect(dmReadWidthPreview()).toBeNull();

    await mounted.open();
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Reset to default" })));
    expect(dmReadWidthPreference()).toBeNull();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(mounted.status()?.textContent).toBe("Automatic width restored.");
  });

  it("keeps an existing preference editable without limited copy when no chat is active", async () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    act(() => refreshDmReadWidthPreference());
    const mounted = mountRow();
    expect(mounted.summary()?.textContent).toContain("900 px");
    await mounted.open();
    const input = mounted.input()!;
    expect(input.value).toBe("900");
    expect(input.max).toBe("1024");
    expect(mounted.view.container.textContent).toContain(
      "Open a private chat to preview the width.",
    );
    expect(mounted.view.container.textContent).not.toContain("Saved: 900 px.");
    expect(mounted.view.container.textContent).not.toContain("Widen the window to resize.");

    act(() => fireEvent.input(input, { target: { value: "800" } }));
    expect(dmReadWidthPreview()).toBeNull();
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Done" })));
    expect(dmReadWidthPreference()).toBe(800);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("800");
  });

  it("drops stale pane limits after leaving a chat and re-enters them on the next private chat", async () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "1024");
    act(() => refreshDmReadWidthPreference());
    const mounted = mountRow({ paneWidth: 704, flowWidth: 656 });
    await mounted.open();
    expect(mounted.input()!.value).toBe("656");
    expect(mounted.input()!.max).toBe("656");
    expect(mounted.view.container.textContent).toContain(
      "Saved: 1024 px. This pane fits 656 px. Widen it to restore your choice.",
    );
    act(() => fireEvent.input(mounted.input()!, { target: { value: "650" } }));
    expect(dmReadWidthPreview()).toBe(650);
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Cancel" })));

    // Leaving the private chat clears the live measurement; the window can be
    // resized without the settings row keeping the old 704/656 pane.
    act(() => reportDmReadWidthLayout({ paneWidth: 0, flowWidth: 0 }));
    await mounted.open();
    expect(mounted.input()!.value).toBe("1024");
    expect(mounted.input()!.max).toBe("1024");
    expect(mounted.view.container.textContent).toContain(
      "Open a private chat to preview the width.",
    );
    expect(mounted.view.container.textContent).toContain("Available here: 640–1024 px");
    expect(mounted.view.container.textContent).not.toContain("Saved: 1024 px.");
    act(() => fireEvent.input(mounted.input()!, { target: { value: "900" } }));
    expect(dmReadWidthPreview()).toBeNull();
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Cancel" })));

    // Opening another private chat restores live preview and limited copy.
    act(() => reportDmReadWidthLayout({ paneWidth: 1124, flowWidth: 1076 }));
    await mounted.open();
    expect(mounted.input()!.value).toBe("996");
    expect(mounted.view.container.textContent).toContain(
      "Saved: 1024 px. This pane fits 996 px. Widen it to restore your choice.",
    );
    act(() => fireEvent.input(mounted.input()!, { target: { value: "900" } }));
    expect(dmReadWidthPreview()).toBe(900);
  });

  it("rolls back preview and releases its Escape layer when the settings section hides", async () => {
    const [shown, setShown] = createSignal(true);
    const mounted = mountRow({ paneWidth: 1124, shown });
    await mounted.open();
    act(() => fireEvent.input(mounted.input()!, { target: { value: "900" } }));
    expect(dmReadWidthPreview()).toBe(900);
    expect(shortcutLayerCount()).toBe(1);

    act(() => setShown(false));
    expect(dmReadWidthPreview()).toBeNull();
    expect(mounted.input()).toBeNull();
    expect(shortcutLayerCount()).toBe(0);

    act(() => setShown(true));
    await mounted.open();
    expect(mounted.input()!.value).toBe("720");
    expect(dmReadWidthPreview()).toBeNull();
  });

  it("keeps a stored preference editable with a coarse pointer", async () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    act(() => refreshDmReadWidthPreference());
    const mounted = mountRow({ paneWidth: 1124, fine: false });
    expect(mounted.summary()?.textContent).toContain("900 px");
    await mounted.open();
    expect(mounted.input()!.value).toBe("900");
    expect(mounted.view.container.textContent).toContain("Messages adapt to smaller windows.");
    expect(mounted.view.container.textContent).not.toContain("Move the pointer just outside");
    act(() => fireEvent.input(mounted.input()!, { target: { value: "950" } }));
    expect(dmReadWidthPreview()).toBe(950);
    act(() => fireEvent.click(mounted.view.getByRole("button", { name: "Done" })));
    expect(dmReadWidthPreference()).toBe(950);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("950");
  });
});
