import { render } from "@solidjs/testing-library";
import { onCleanup } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { THEME_MEDIA_QUERY } from "@/shared/lib/interaction";
import {
  stubClipboard,
  stubDesktopBridge,
  stubMatchMedia,
  stubObjectUrl,
  stubResizeObserver,
  stubScrollIntoView,
} from "./browserEnv";

const initialMatchMedia = Object.getOwnPropertyDescriptor(window, "matchMedia");
const initialInnerWidth = Object.getOwnPropertyDescriptor(window, "innerWidth");
const initialCreateObjectURL = Object.getOwnPropertyDescriptor(URL, "createObjectURL");
const initialRevokeObjectURL = Object.getOwnPropertyDescriptor(URL, "revokeObjectURL");

describe("browserEnv stubs", () => {
  it("stubs navigator.clipboard and restores it when the test finishes", async () => {
    const original = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    const clip = stubClipboard();
    await navigator.clipboard.writeText("hello");
    expect(clip.writeText).toHaveBeenCalledWith("hello");
    expect("write" in navigator.clipboard).toBe(false);

    const rich = stubClipboard({ write: async () => undefined });
    expect(typeof navigator.clipboard.write).toBe("function");
    rich.restore();
    expect("write" in navigator.clipboard).toBe(false);

    clip.restore();
    expect(Object.getOwnPropertyDescriptor(navigator, "clipboard")).toEqual(original);
  });

  it("leaves no clipboard stub leaked from the previous test", () => {
    expect(navigator.clipboard).toBeUndefined();
  });

  it("stubs matchMedia and innerWidth with reactive width, theme, and query updates", () => {
    const vp = stubMatchMedia({ width: 1024, theme: "light" });
    expect(window.innerWidth).toBe(1024);

    const narrow = window.matchMedia("(max-width: 900px)");
    const dark = window.matchMedia(THEME_MEDIA_QUERY);
    const reduced = window.matchMedia("(prefers-reduced-motion: reduce)");
    expect(narrow.matches).toBe(false);
    expect(dark.matches).toBe(false);
    expect(reduced.matches).toBe(false);

    const narrowEvents: boolean[] = [];
    const darkEvents: boolean[] = [];
    const reducedEvents: boolean[] = [];
    narrow.addEventListener("change", (event) => narrowEvents.push(event.matches));
    dark.addEventListener("change", (event) => darkEvents.push(event.matches));
    reduced.addEventListener("change", (event) => reducedEvents.push(event.matches));

    const resizes = vi.fn();
    window.addEventListener("resize", resizes);
    try {
      vp.setWidth(390);
      expect(window.innerWidth).toBe(390);
      expect(narrow.matches).toBe(true);
      expect(narrowEvents).toEqual([true]);
      expect(resizes).toHaveBeenCalledTimes(1);

      vp.setTheme("dark");
      expect(dark.matches).toBe(true);
      expect(darkEvents).toEqual([true]);

      vp.setQuery("(prefers-reduced-motion: reduce)", true);
      expect(reduced.matches).toBe(true);
      expect(reducedEvents).toEqual([true]);
      expect(vp.listenerCount()).toBe(3);
    } finally {
      window.removeEventListener("resize", resizes);
    }
  });

  it("leaves no matchMedia stub leaked from the previous test", () => {
    expect(Object.getOwnPropertyDescriptor(window, "matchMedia")).toEqual(initialMatchMedia);
    expect(Object.getOwnPropertyDescriptor(window, "innerWidth")).toEqual(initialInnerWidth);
  });

  it("keeps coarse pointers and negated fine queries consistent", () => {
    const coarse = stubMatchMedia("(pointer: coarse)");
    try {
      expect(window.matchMedia("(pointer: coarse)").matches).toBe(true);
      expect(window.matchMedia("(pointer: fine)").matches).toBe(false);
      expect(window.matchMedia("(pointer: fine) and (hover: hover)").matches).toBe(false);
      expect(window.matchMedia("not (pointer: fine)").matches).toBe(true);
      expect(window.matchMedia("(hover: none)").matches).toBe(false);
    } finally {
      coarse.restore();
    }

    const touch = stubMatchMedia("(hover: none)");
    try {
      expect(window.matchMedia("(hover: none)").matches).toBe(true);
      expect(window.matchMedia("(pointer: fine) and (hover: hover)").matches).toBe(false);
      expect(window.matchMedia("(pointer: fine)").matches).toBe(true);
    } finally {
      touch.restore();
    }
  });

  it("stubs window.nehaDesktop and cleans it up automatically", () => {
    const openSpaces = vi.fn();
    stubDesktopBridge({ openSpaces });
    expect(window.nehaDesktop).toBeDefined();
    expect((window.nehaDesktop as { openSpaces?: unknown }).openSpaces).toBe(openSpaces);
  });

  it("leaves no nehaDesktop stub leaked from the previous test", () => {
    expect(window.nehaDesktop).toBeUndefined();
  });

  it("stubs Element.prototype.scrollIntoView and records scrolled targets", () => {
    const scroll = stubScrollIntoView();
    const div = document.createElement("div");
    div.scrollIntoView({ block: "nearest" });
    expect(scroll.mock).toHaveBeenCalledWith({ block: "nearest" });
    expect(scroll.targets).toEqual([div]);
  });

  it("leaves no scrollIntoView stub leaked from the previous test", () => {
    expect(Element.prototype.scrollIntoView).toBeUndefined();
  });

  it("stubs URL object URLs and keeps them available during Solid onCleanup", () => {
    const urls = stubObjectUrl({ url: "blob:preview" });
    const created = URL.createObjectURL(new Blob(["pdf"]));
    expect(created).toBe("blob:preview");
    expect(urls.created).toHaveLength(1);

    // Mount a component whose cleanup revokes the blob URL without explicit
    // `cleanup()` in the test body; `browserEnv` unmounts before restoring URL.
    render(() => {
      onCleanup(() => {
        URL.revokeObjectURL(created);
      });
      return document.createElement("div");
    });
  });

  it("leaves no URL object URL stubs leaked from the previous test", () => {
    expect(Object.getOwnPropertyDescriptor(URL, "createObjectURL")).toEqual(initialCreateObjectURL);
    expect(Object.getOwnPropertyDescriptor(URL, "revokeObjectURL")).toEqual(initialRevokeObjectURL);
  });

  it("stubs ResizeObserver, tracks targets, and dispatches resize callbacks", () => {
    const ro = stubResizeObserver();
    const target = document.createElement("div");
    const cb = vi.fn();
    const observer = new ResizeObserver(cb);
    observer.observe(target);

    expect(ro.instances).toHaveLength(1);
    expect(ro.instances[0]?.targets).toEqual([target]);

    ro.trigger(target);
    expect(cb).toHaveBeenCalledTimes(1);

    observer.unobserve(target);
    ro.trigger(target);
    expect(cb).toHaveBeenCalledTimes(1);

    observer.observe(target);
    observer.disconnect();
    expect(ro.instances[0]?.disconnected).toBe(true);
    ro.trigger();
    expect(cb).toHaveBeenCalledTimes(1);
  });

  it("leaves no ResizeObserver stub leaked from the previous test", () => {
    expect(globalThis.ResizeObserver).toBeUndefined();
  });
});
