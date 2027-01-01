import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  cancelDmReadWidthPreview,
  claimDmReadWidthLayout,
  clearDmReadWidthLayout,
  commitDmReadWidth,
  createDmReadWidthLayoutToken,
  DM_FINE_POINTER_QUERY,
  DM_READ_WIDTH_HANDLE_MIN_PANE,
  DM_READ_WIDTH_MAX,
  DM_READ_WIDTH_MIN,
  DM_READ_WIDTH_STORAGE_KEY,
  DM_READ_WIDTH_WIDE,
  DM_READ_WIDTH_WIDE_PANE,
  dmReadWidthLayout,
  dmReadWidthLayoutActive,
  dmReadWidthPreference,
  dmReadWidthPreview,
  dmReadWidthRevision,
  dmWidthBounds,
  dmWidthHandlesAvailable,
  parseDmReadWidth,
  previewDmReadWidth,
  refreshDmReadWidthPreference,
  releaseDmReadWidthLayout,
  reportDmReadWidthLayout,
  resolveDmReadWidth,
} from "./index";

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

beforeEach(resetStore);

afterEach(() => {
  vi.restoreAllMocks();
  resetStore();
});

describe("dmReadWidth geometry", () => {
  it("derives automatic width, maximum, adjustability, and handles from the pane and flow", () => {
    expect(dmWidthBounds(1124, 1076)).toMatchObject({
      automatic: 720,
      max: 996,
      adjustable: true,
      handles: true,
    });
    expect(dmWidthBounds(1604, 1556)).toMatchObject({
      automatic: DM_READ_WIDTH_WIDE,
      max: DM_READ_WIDTH_MAX,
      adjustable: true,
      handles: true,
    });
    expect(dmWidthBounds(2244, 2196)).toMatchObject({
      automatic: DM_READ_WIDTH_WIDE,
      max: DM_READ_WIDTH_MAX,
      adjustable: true,
      handles: true,
    });
    expect(dmWidthBounds(736, 688)).toMatchObject({
      automatic: 688,
      max: 688,
      adjustable: true,
      handles: false,
    });
    expect(dmWidthBounds(704, 656)).toMatchObject({
      automatic: 656,
      max: 656,
      adjustable: true,
      handles: false,
    });
    expect(dmWidthBounds(613, 565)).toMatchObject({
      automatic: 565,
      max: 565,
      adjustable: false,
      handles: false,
    });
  });

  it("switches the automatic tier at 1440 and requires 848px of pane for handles", () => {
    expect(dmWidthBounds(DM_READ_WIDTH_WIDE_PANE - 1, 1076).automatic).toBe(720);
    expect(dmWidthBounds(DM_READ_WIDTH_WIDE_PANE, 1076).automatic).toBe(800);

    expect(DM_READ_WIDTH_HANDLE_MIN_PANE).toBe(848);
    expect(dmWidthBounds(847, 900)).toMatchObject({ max: 720, handles: false });
    expect(dmWidthBounds(848, 900)).toMatchObject({ max: 720, handles: true });
    expect(dmWidthBounds(849, 900)).toMatchObject({ max: 721, handles: true });
  });

  it("keeps the flow as the floor boundary at 639, 640, and 641", () => {
    expect(dmWidthBounds(1200, 639)).toMatchObject({
      automatic: 639,
      max: 639,
      adjustable: false,
      handles: false,
    });
    expect(dmWidthBounds(1200, 640)).toMatchObject({
      automatic: 640,
      max: 640,
      adjustable: false,
      handles: false,
    });
    expect(dmWidthBounds(1200, 641)).toMatchObject({
      automatic: 641,
      max: 641,
      adjustable: true,
      handles: true,
    });
  });

  it("caps the maximum at 1024 and normalizes invalid measurements", () => {
    expect(dmWidthBounds(99999, 99999).max).toBe(DM_READ_WIDTH_MAX);
    expect(dmWidthBounds(1124.9, 1076.9)).toMatchObject({ paneWidth: 1124, flowWidth: 1076 });
    expect(dmWidthBounds(-10, Number.NaN)).toMatchObject({
      paneWidth: 0,
      flowWidth: 0,
      automatic: 0,
      max: 0,
      adjustable: false,
      handles: false,
    });
  });

  it("resolves automatic and stored widths with clamping and the 640 floor", () => {
    const regular = dmWidthBounds(1124, 1076);
    expect(resolveDmReadWidth(regular, null)).toBe(720);
    expect(resolveDmReadWidth(regular, 900)).toBe(900);
    expect(resolveDmReadWidth(regular, 900.4)).toBe(900);
    expect(resolveDmReadWidth(regular, 900.6)).toBe(901);
    expect(resolveDmReadWidth(regular, 500)).toBe(DM_READ_WIDTH_MIN);
    expect(resolveDmReadWidth(regular, 2000)).toBe(996);
    expect(resolveDmReadWidth(regular, Number.NaN)).toBe(720);
    expect(resolveDmReadWidth(regular, Number.POSITIVE_INFINITY)).toBe(720);

    const wide = dmWidthBounds(1604, 1556);
    expect(resolveDmReadWidth(wide, null)).toBe(800);
    expect(resolveDmReadWidth(wide, 2000)).toBe(DM_READ_WIDTH_MAX);

    const unadjustable = dmWidthBounds(613, 565);
    expect(resolveDmReadWidth(unadjustable, null)).toBe(565);
    expect(resolveDmReadWidth(unadjustable, 900)).toBe(565);

    const floor = dmWidthBounds(1200, 640);
    expect(resolveDmReadWidth(floor, null)).toBe(640);
    expect(resolveDmReadWidth(floor, 900)).toBe(640);
  });

  it("enables handles only for a desktop fine-pointer layout with room", () => {
    const roomy = dmWidthBounds(1124, 1076);
    expect(dmWidthHandlesAvailable(roomy, false, true)).toBe(true);
    expect(dmWidthHandlesAvailable(roomy, true, true)).toBe(false);
    expect(dmWidthHandlesAvailable(roomy, false, false)).toBe(false);

    const narrowPane = dmWidthBounds(736, 688);
    expect(dmWidthHandlesAvailable(narrowPane, false, true)).toBe(false);
    expect(DM_FINE_POINTER_QUERY).toContain("any-pointer: fine");
  });

  it("parses only stored integer widths within the allowed range", () => {
    expect(parseDmReadWidth("640")).toBe(640);
    expect(parseDmReadWidth("900")).toBe(900);
    expect(parseDmReadWidth("1024")).toBe(1024);
    for (const raw of [
      null,
      "",
      " 900",
      "900 ",
      "0720",
      "0639",
      "639",
      "1025",
      "640.5",
      "-640",
      "abc",
      "1e3",
    ]) {
      expect(parseDmReadWidth(raw), String(raw)).toBeNull();
    }
  });
});

describe("dmReadWidth store", () => {
  it("previews valid values and ignores invalid ones", () => {
    act(() => previewDmReadWidth(900));
    expect(dmReadWidthPreview()).toBe(900);
    act(() => {
      previewDmReadWidth(639);
      previewDmReadWidth(1025);
      previewDmReadWidth(900.5);
      previewDmReadWidth(Number.NaN);
    });
    expect(dmReadWidthPreview()).toBe(900);

    act(() => cancelDmReadWidthPreview());
    expect(dmReadWidthPreview()).toBeNull();
    act(() => previewDmReadWidth(null));
    expect(dmReadWidthPreview()).toBeNull();
  });

  it("commits changed values once, persists the decimal string, and restores auto by removal", () => {
    act(() => previewDmReadWidth(800));
    expect(act(() => commitDmReadWidth(900))).toEqual({
      changed: true,
      saved: true,
      announcement: null,
    });
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("900");
    expect(dmReadWidthPreference()).toBe(900);
    expect(dmReadWidthPreview()).toBeNull();

    expect(act(() => commitDmReadWidth(900))).toEqual({
      changed: false,
      saved: true,
      announcement: null,
    });
    expect(act(() => commitDmReadWidth(null))).toEqual({
      changed: true,
      saved: true,
      announcement: "restored",
    });
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(dmReadWidthPreference()).toBeNull();
    expect(act(() => commitDmReadWidth(null))).toEqual({
      changed: false,
      saved: true,
      announcement: null,
    });
  });

  it("rejects out-of-range commits without touching storage", () => {
    expect(act(() => commitDmReadWidth(639))).toEqual({
      changed: false,
      saved: true,
      announcement: null,
    });
    expect(act(() => commitDmReadWidth(1025))).toEqual({
      changed: false,
      saved: true,
      announcement: null,
    });
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();
    expect(dmReadWidthPreference()).toBeNull();
  });

  it("keeps the width in memory and announces when storage refuses a write", () => {
    const setItem = vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => {
      throw new Error("storage denied");
    });
    expect(act(() => commitDmReadWidth(900))).toEqual({
      changed: true,
      saved: false,
      announcement: "notSaved",
    });
    expect(dmReadWidthPreference()).toBe(900);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();

    setItem.mockRestore();
    expect(act(() => commitDmReadWidth(920))).toEqual({
      changed: true,
      saved: true,
      announcement: null,
    });
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("920");
  });

  it("announces when clearing fails to persist and returns to the stored answer on refresh", () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    act(() => refreshDmReadWidthPreference());
    const removeItem = vi.spyOn(Storage.prototype, "removeItem").mockImplementation(() => {
      throw new Error("storage denied");
    });

    expect(act(() => commitDmReadWidth(null))).toEqual({
      changed: true,
      saved: false,
      announcement: "notSaved",
    });
    expect(dmReadWidthPreference()).toBeNull();
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBe("900");

    removeItem.mockRestore();
    act(() => refreshDmReadWidthPreference());
    expect(dmReadWidthPreference()).toBe(900);
  });

  it("treats a denied read as no preference and remembers the browser value after refresh", () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "900");
    const getItem = vi.spyOn(Storage.prototype, "getItem").mockImplementation(() => {
      throw new Error("storage denied");
    });
    act(() => refreshDmReadWidthPreference());
    expect(dmReadWidthPreference()).toBeNull();
    expect(act(() => commitDmReadWidth(639))).toEqual({
      changed: false,
      saved: false,
      announcement: "notSaved",
    });

    getItem.mockRestore();
    act(() => refreshDmReadWidthPreference());
    expect(dmReadWidthPreference()).toBe(900);
  });

  it("refreshes the stored value and clears a preview", () => {
    localStorage.setItem(DM_READ_WIDTH_STORAGE_KEY, "950");
    act(() => previewDmReadWidth(800));
    act(() => refreshDmReadWidthPreference());
    expect(dmReadWidthPreference()).toBe(950);
    expect(dmReadWidthPreview()).toBeNull();
  });

  it("synchronizes external storage changes, cancels previews, and bumps the revision", () => {
    const before = dmReadWidthRevision();
    act(() => previewDmReadWidth(800));
    act(() =>
      window.dispatchEvent(
        new StorageEvent("storage", {
          key: DM_READ_WIDTH_STORAGE_KEY,
          newValue: "950",
          storageArea: localStorage,
        }),
      ),
    );
    expect(dmReadWidthPreference()).toBe(950);
    expect(dmReadWidthPreview()).toBeNull();
    expect(dmReadWidthRevision()).toBe(before + 1);
    expect(localStorage.getItem(DM_READ_WIDTH_STORAGE_KEY)).toBeNull();

    act(() =>
      window.dispatchEvent(new StorageEvent("storage", { key: "unrelated", newValue: "900" })),
    );
    expect(dmReadWidthRevision()).toBe(before + 1);

    act(() => previewDmReadWidth(800));
    act(() =>
      window.dispatchEvent(
        new StorageEvent("storage", { key: DM_READ_WIDTH_STORAGE_KEY, newValue: "bad" }),
      ),
    );
    expect(dmReadWidthPreference()).toBeNull();
    expect(dmReadWidthPreview()).toBeNull();
    expect(dmReadWidthRevision()).toBe(before + 2);

    act(() => previewDmReadWidth(800));
    act(() => window.dispatchEvent(new StorageEvent("storage", { key: null })));
    expect(dmReadWidthPreference()).toBeNull();
    expect(dmReadWidthPreview()).toBeNull();
    expect(dmReadWidthRevision()).toBe(before + 3);

    // A sessionStorage.clear() event has key null too, but it must not touch
    // the width preference stored in localStorage.
    act(() => commitDmReadWidth(940));
    act(() => previewDmReadWidth(800));
    act(() =>
      window.dispatchEvent(
        new StorageEvent("storage", {
          key: null,
          storageArea: sessionStorage,
        }),
      ),
    );
    expect(dmReadWidthPreference()).toBe(940);
    expect(dmReadWidthPreview()).toBe(800);
    expect(dmReadWidthRevision()).toBe(before + 3);
  });

  it("normalizes reported layout metrics and exposes them to readers", () => {
    act(() => reportDmReadWidthLayout({ paneWidth: 1124.9, flowWidth: 1076.9 }));
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 1124, flowWidth: 1076 });
    expect(dmReadWidthLayoutActive()).toBe(true);

    act(() => reportDmReadWidthLayout({ paneWidth: -5, flowWidth: Number.NaN }));
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 0, flowWidth: 0 });
    expect(dmReadWidthLayoutActive()).toBe(false);
  });

  it("keeps only the active private chat's measurement and releases it on leaving", () => {
    const first = createDmReadWidthLayoutToken();
    const second = createDmReadWidthLayoutToken();

    act(() => claimDmReadWidthLayout(first));
    act(() => reportDmReadWidthLayout({ paneWidth: 704, flowWidth: 656 }, first));
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 704, flowWidth: 656 });
    expect(dmReadWidthLayoutActive()).toBe(true);

    // A stale report from another view is ignored.
    act(() => reportDmReadWidthLayout({ paneWidth: 1124, flowWidth: 1076 }, second));
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 704, flowWidth: 656 });

    // Claiming a new private chat clears the previous measurement immediately.
    act(() => claimDmReadWidthLayout(second));
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 0, flowWidth: 0 });
    expect(dmReadWidthLayoutActive()).toBe(false);
    act(() => reportDmReadWidthLayout({ paneWidth: 1124, flowWidth: 1076 }, second));
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 1124, flowWidth: 1076 });

    // The retiring owner cannot clear the new owner's layout.
    act(() => releaseDmReadWidthLayout(first));
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 1124, flowWidth: 1076 });
    act(() => releaseDmReadWidthLayout(second));
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 0, flowWidth: 0 });
    expect(dmReadWidthLayoutActive()).toBe(false);

    act(() => claimDmReadWidthLayout(first));
    act(() => reportDmReadWidthLayout({ paneWidth: 736, flowWidth: 688 }, first));
    act(() => clearDmReadWidthLayout());
    expect(dmReadWidthLayout()).toEqual({ paneWidth: 0, flowWidth: 0 });
  });
});
