// Opt-in browser environment stubs that capture original property descriptors
// and automatically restore them via Vitest's `onTestFinished` hook so globals
// never leak across tests.
import { cleanup } from "@solidjs/testing-library";
import { type Mock, onTestFinished, vi } from "vitest";

import type { LauncherBridge, SpacePageBridge } from "@/shared/desktop";
import { THEME_MEDIA_QUERY } from "@/shared/lib/interaction";

function captureProperty(target: object, key: PropertyKey): PropertyDescriptor | undefined {
  return Object.getOwnPropertyDescriptor(target, key);
}

function restoreProperty(
  target: object,
  key: PropertyKey,
  original: PropertyDescriptor | undefined,
): void {
  if (original) Object.defineProperty(target, key, original);
  else Reflect.deleteProperty(target, key);
}

function defineGlobal(target: object, key: PropertyKey, value: unknown): void {
  Object.defineProperty(target, key, {
    configurable: true,
    writable: true,
    value,
  });
}

function registerCleanup(restore: () => void): () => void {
  let restored = false;
  const once = () => {
    if (restored) return;
    restored = true;
    restore();
  };
  try {
    onTestFinished(() => {
      // Unmount rendered Solid trees while the stub is still installed so
      // `onCleanup` hooks (such as `URL.revokeObjectURL` or media listeners)
      // finish cleanly before globals revert, and always restore globals even
      // if a cleanup callback throws.
      try {
        cleanup();
      } finally {
        once();
      }
    });
  } catch {
    // Called outside a running test (e.g. a suite-level hook); caller owns
    // invoking `restore()`.
  }
  return once;
}

// ---------------------------------------------------------------------------
// Clipboard
// ---------------------------------------------------------------------------

export interface ClipboardStubOptions {
  writeText?: (text: string) => Promise<void>;
  readText?: () => Promise<string>;
  write?: (items: ClipboardItems) => Promise<void>;
  read?: () => Promise<ClipboardItems>;
}

export interface ClipboardStub {
  writeText: Mock<(text: string) => Promise<void>>;
  readText: Mock<() => Promise<string>>;
  write?: Mock<(items: ClipboardItems) => Promise<void>>;
  read?: Mock<() => Promise<ClipboardItems>>;
  restore(): void;
}

function asMock<T extends (...args: never[]) => unknown>(fn: T | undefined, fallback: T): Mock<T> {
  if (fn && vi.isMockFunction(fn)) return fn as unknown as Mock<T>;
  return vi.fn<T>(fn ?? fallback);
}

export function stubClipboard(
  options: ClipboardStubOptions & { write: (items: ClipboardItems) => Promise<void> },
): ClipboardStub & { write: Mock<(items: ClipboardItems) => Promise<void>> };
export function stubClipboard(options?: ClipboardStubOptions): ClipboardStub;
export function stubClipboard(options: ClipboardStubOptions = {}): ClipboardStub {
  const original = captureProperty(navigator, "clipboard");
  const writeText = asMock(options.writeText, async () => undefined);
  const readText = asMock(options.readText, async () => "");
  const write = options.write ? asMock(options.write, async () => undefined) : undefined;
  const read = options.read ? asMock(options.read, async () => []) : undefined;

  const value: Record<string, unknown> = { writeText, readText };
  if (write) value.write = write;
  if (read) value.read = read;
  defineGlobal(navigator, "clipboard", value);

  const restore = registerCleanup(() => restoreProperty(navigator, "clipboard", original));
  return { writeText, readText, ...(write ? { write } : {}), ...(read ? { read } : {}), restore };
}

// ---------------------------------------------------------------------------
// matchMedia + innerWidth
// ---------------------------------------------------------------------------

export interface MatchMediaStubOptions {
  /** Initial viewport width in CSS pixels; also defines `window.innerWidth`. */
  width?: number;
  /** Initial system colour scheme reported for `THEME_MEDIA_QUERY`. */
  theme?: "light" | "dark";
  /** Per-query explicit match overrides (checked before `matches` and viewport rules). */
  queries?: Record<string, boolean>;
  /** Custom fallback matcher for queries not present in `queries`. */
  matches?: boolean | ((query: string) => boolean);
}

export interface MatchMediaStub {
  readonly width: number;
  readonly theme: "light" | "dark";
  setWidth(width: number): void;
  setTheme(theme: "light" | "dark"): void;
  setQuery(query: string, matches: boolean): void;
  setMatches(matcher: boolean | ((query: string) => boolean) | undefined): void;
  listenerCount(query?: string): number;
  clearListeners(): void;
  reset(next?: { width?: number; theme?: "light" | "dark" }): void;
  restore(): void;
}

type MediaListener = (event: MediaQueryListEvent) => void;
type MediaListenerEntry = MediaListener | { handleEvent(event: MediaQueryListEvent): void };

function invokeMediaListener(listener: MediaListenerEntry, event: MediaQueryListEvent): void {
  if (typeof listener === "function") listener(event);
  else listener.handleEvent(event);
}

/**
 * Installs a controllable `window.matchMedia` (and optional `window.innerWidth`)
 * stub shared by `view.tsx` and standalone responsive/theme tests.
 */
export function stubMatchMedia(input: string | MatchMediaStubOptions = {}): MatchMediaStub {
  const options: MatchMediaStubOptions =
    typeof input === "string" ? { queries: { [input]: true } } : input;
  const originalMatchMedia = captureProperty(window, "matchMedia");
  const originalInnerWidth = captureProperty(window, "innerWidth");
  const managesWidth = options.width !== undefined;

  let currentWidth = options.width ?? 1024;
  let currentTheme: "light" | "dark" = options.theme ?? "light";
  const initialMatcher = options.matches;
  let customMatcher = initialMatcher;
  const queryOverrides = new Map<string, boolean>(Object.entries(options.queries ?? {}));
  const listeners = new Map<string, Set<MediaListenerEntry>>();
  const lists = new Map<string, Set<MediaQueryList>>();

  const featureOverride = (feature: string, value: string): boolean | undefined => {
    for (const [query, matches] of queryOverrides) {
      const normalized = query.trim().replace(/\s+/g, " ").toLowerCase();
      if (normalized === `(${feature}: ${value})`) return matches;
    }
    return undefined;
  };
  const pointerMatches = (value: "fine" | "coarse" | "none"): boolean => {
    const exact = featureOverride("pointer", value);
    if (exact !== undefined) return exact;
    if (value === "fine") {
      return (
        featureOverride("pointer", "coarse") !== true && featureOverride("pointer", "none") !== true
      );
    }
    if (value === "coarse") return featureOverride("pointer", "fine") === false;
    return false;
  };
  const hoverMatches = (value: "hover" | "none"): boolean => {
    const exact = featureOverride("hover", value);
    if (exact !== undefined) return exact;
    if (value === "hover") return featureOverride("hover", "none") !== true;
    return featureOverride("hover", "hover") === false;
  };
  const evaluateCondition = (condition: string): boolean => {
    const trimmed = condition.trim();
    if (trimmed === "all" || trimmed === "screen") return true;
    if (trimmed === THEME_MEDIA_QUERY) return currentTheme === "dark";
    const maxWidth = /^\(max-width:\s*(\d+)px\)$/.exec(trimmed);
    if (maxWidth) return currentWidth <= Number(maxWidth[1]);
    const minWidth = /^\(min-width:\s*(\d+)px\)$/.exec(trimmed);
    if (minWidth) return currentWidth >= Number(minWidth[1]);
    const pointer = /^\(pointer\s*:\s*(fine|coarse|none)\)$/.exec(trimmed);
    if (pointer) return pointerMatches(pointer[1] as "fine" | "coarse" | "none");
    const hover = /^\(hover\s*:\s*(hover|none)\)$/.exec(trimmed);
    if (hover) return hoverMatches(hover[1] as "hover" | "none");
    return false;
  };
  const evaluateBranch = (branch: string): boolean => {
    let text = branch.trim();
    if (text === "") return false;
    let negate = false;
    if (/^not\b/i.test(text)) {
      negate = true;
      text = text.replace(/^not\b/i, "").trim();
    }
    if (/^only\b/i.test(text)) text = text.replace(/^only\b/i, "").trim();
    const parts = text
      .split(/\s+and\s+/i)
      .map((part) => part.trim())
      .filter(Boolean);
    const matched = parts.length > 0 && parts.every(evaluateCondition);
    return negate ? !matched : matched;
  };
  const evaluateQuery = (query: string): boolean => {
    const override = queryOverrides.get(query);
    if (override !== undefined) return override;
    if (customMatcher !== undefined) {
      return typeof customMatcher === "function" ? customMatcher(query) : customMatcher;
    }
    const branches = query
      .split(",")
      .map((branch) => branch.trim())
      .filter(Boolean);
    return branches.some(evaluateBranch);
  };

  const listenerSet = (query: string): Set<MediaListenerEntry> => {
    let known = listeners.get(query);
    if (!known) {
      known = new Set();
      listeners.set(query, known);
    }
    return known;
  };

  const notifyQuery = (query: string, matches: boolean): void => {
    const event = { matches, media: query } as MediaQueryListEvent;
    for (const mql of [...(lists.get(query) ?? [])]) {
      mql.onchange?.(event);
    }
    for (const listener of [...(listeners.get(query) ?? [])]) {
      invokeMediaListener(listener, event);
    }
  };

  const trackedQueries = (): string[] => {
    const seen = new Set<string>();
    for (const query of listeners.keys()) seen.add(query);
    for (const query of lists.keys()) seen.add(query);
    return [...seen];
  };

  const notifyChanged = (before: Map<string, boolean>): void => {
    for (const [query, prev] of before) {
      const next = evaluateQuery(query);
      if (prev !== next) notifyQuery(query, next);
    }
  };

  const snapshotQueries = (): Map<string, boolean> => {
    const snapshot = new Map<string, boolean>();
    for (const query of trackedQueries()) snapshot.set(query, evaluateQuery(query));
    return snapshot;
  };

  const matchMediaImpl = (query: string): MediaQueryList => {
    const mql = {
      get matches() {
        return evaluateQuery(query);
      },
      get media() {
        return query;
      },
      onchange: null as ((this: MediaQueryList, ev: MediaQueryListEvent) => unknown) | null,
      addEventListener: (_type: string, listener: MediaListenerEntry | null) => {
        if (listener) listenerSet(query).add(listener);
      },
      removeEventListener: (_type: string, listener: MediaListenerEntry | null) => {
        if (listener) listeners.get(query)?.delete(listener);
      },
      addListener: (listener: MediaListener | null) => {
        if (listener) listenerSet(query).add(listener);
      },
      removeListener: (listener: MediaListener | null) => {
        if (listener) listeners.get(query)?.delete(listener);
      },
      dispatchEvent: () => true,
    } as unknown as MediaQueryList;
    let queryLists = lists.get(query);
    if (!queryLists) {
      queryLists = new Set();
      lists.set(query, queryLists);
    }
    queryLists.add(mql);
    return mql;
  };

  const install = (): void => {
    defineGlobal(window, "matchMedia", matchMediaImpl);
    if (managesWidth) defineGlobal(window, "innerWidth", currentWidth);
  };
  install();

  let widthDefined = managesWidth;
  const restore = registerCleanup(() => {
    listeners.clear();
    lists.clear();
    restoreProperty(window, "matchMedia", originalMatchMedia);
    if (widthDefined) restoreProperty(window, "innerWidth", originalInnerWidth);
  });

  return {
    get width() {
      return currentWidth;
    },
    get theme() {
      return currentTheme;
    },
    setWidth(width: number) {
      const before = snapshotQueries();
      currentWidth = width;
      widthDefined = true;
      defineGlobal(window, "innerWidth", width);
      window.dispatchEvent(new Event("resize"));
      notifyChanged(before);
    },
    setTheme(theme: "light" | "dark") {
      if (theme === currentTheme) return;
      const before = evaluateQuery(THEME_MEDIA_QUERY);
      currentTheme = theme;
      const next = evaluateQuery(THEME_MEDIA_QUERY);
      if (before !== next) notifyQuery(THEME_MEDIA_QUERY, next);
    },
    setQuery(query: string, matches: boolean) {
      const before = evaluateQuery(query);
      queryOverrides.set(query, matches);
      if (before !== matches) notifyQuery(query, matches);
    },
    setMatches(matcher: boolean | ((query: string) => boolean) | undefined) {
      const before = snapshotQueries();
      customMatcher = matcher;
      notifyChanged(before);
    },
    listenerCount(query?: string): number {
      if (query !== undefined) return listeners.get(query)?.size ?? 0;
      let total = 0;
      for (const set of listeners.values()) total += set.size;
      return total;
    },
    clearListeners() {
      listeners.clear();
      lists.clear();
    },
    reset(next?: { width?: number; theme?: "light" | "dark" }) {
      currentWidth = next?.width ?? options.width ?? 1024;
      currentTheme = next?.theme ?? options.theme ?? "light";
      customMatcher = initialMatcher;
      queryOverrides.clear();
      for (const [key, value] of Object.entries(options.queries ?? {})) {
        queryOverrides.set(key, value);
      }
      listeners.clear();
      lists.clear();
      defineGlobal(window, "matchMedia", matchMediaImpl);
      if (widthDefined || next?.width !== undefined) {
        widthDefined = true;
        defineGlobal(window, "innerWidth", currentWidth);
      }
    },
    restore,
  };
}

// ---------------------------------------------------------------------------
// Desktop bridge (`window.nehaDesktop`)
// ---------------------------------------------------------------------------

export type DesktopBridgeInput =
  Partial<LauncherBridge> | Partial<SpacePageBridge> | Record<string, unknown>;

export interface DesktopBridgeStub<T extends DesktopBridgeInput | undefined> {
  readonly bridge: T;
  restore(): void;
}

export function stubDesktopBridge<T extends DesktopBridgeInput | undefined>(
  bridge: T,
): DesktopBridgeStub<T> {
  const original = captureProperty(window, "nehaDesktop");
  if (bridge === undefined) Reflect.deleteProperty(window, "nehaDesktop");
  else defineGlobal(window, "nehaDesktop", bridge);
  const restore = registerCleanup(() => restoreProperty(window, "nehaDesktop", original));
  return { bridge, restore };
}

// ---------------------------------------------------------------------------
// Element.prototype.scrollIntoView
// ---------------------------------------------------------------------------

export interface ScrollIntoViewStub {
  mock: Mock<(arg?: boolean | ScrollIntoViewOptions) => void>;
  readonly targets: Element[];
  restore(): void;
}

export function stubScrollIntoView(
  impl?: (this: Element, arg?: boolean | ScrollIntoViewOptions) => void,
): ScrollIntoViewStub {
  const originalElement = captureProperty(Element.prototype, "scrollIntoView");
  const originalHtml = captureProperty(HTMLElement.prototype, "scrollIntoView");
  const targets: Element[] = [];
  const mock = vi.fn(function (this: Element, arg?: boolean | ScrollIntoViewOptions) {
    targets.push(this);
    impl?.call(this, arg);
  });
  // Remove any own override on HTMLElement.prototype so Element.prototype is not shadowed.
  if (originalHtml) Reflect.deleteProperty(HTMLElement.prototype, "scrollIntoView");
  defineGlobal(Element.prototype, "scrollIntoView", mock);

  const restore = registerCleanup(() => {
    restoreProperty(Element.prototype, "scrollIntoView", originalElement);
    restoreProperty(HTMLElement.prototype, "scrollIntoView", originalHtml);
  });
  return { mock, targets, restore };
}

// ---------------------------------------------------------------------------
// URL.createObjectURL / URL.revokeObjectURL
// ---------------------------------------------------------------------------

export interface ObjectUrlStubOptions {
  /** Fixed URL to return from every `createObjectURL` call. */
  url?: string;
  /** Custom `createObjectURL` implementation. */
  create?: (obj: Blob | MediaSource) => string;
  /** Custom `revokeObjectURL` implementation. */
  revoke?: (url: string) => void;
}

export interface ObjectUrlStub {
  createObjectURL: Mock<(obj: Blob | MediaSource) => string>;
  revokeObjectURL: Mock<(url: string) => void>;
  readonly created: Array<{ obj: Blob | MediaSource; url: string }>;
  readonly revoked: string[];
  restore(): void;
}

export function stubObjectUrl(options: ObjectUrlStubOptions = {}): ObjectUrlStub {
  const originalCreate = captureProperty(URL, "createObjectURL");
  const originalRevoke = captureProperty(URL, "revokeObjectURL");
  const created: Array<{ obj: Blob | MediaSource; url: string }> = [];
  const revoked: string[] = [];
  let seq = 0;

  const createObjectURL = vi.fn((obj: Blob | MediaSource) => {
    seq += 1;
    const url = options.create ? options.create(obj) : (options.url ?? `blob:test-${seq}`);
    created.push({ obj, url });
    return url;
  });
  const revokeObjectURL = vi.fn((url: string) => {
    revoked.push(url);
    options.revoke?.(url);
  });

  defineGlobal(URL, "createObjectURL", createObjectURL);
  defineGlobal(URL, "revokeObjectURL", revokeObjectURL);

  const restore = registerCleanup(() => {
    restoreProperty(URL, "createObjectURL", originalCreate);
    restoreProperty(URL, "revokeObjectURL", originalRevoke);
  });
  return { createObjectURL, revokeObjectURL, created, revoked, restore };
}

// ---------------------------------------------------------------------------
// ResizeObserver
// ---------------------------------------------------------------------------

export interface ResizeObserverInstance {
  readonly callback: ResizeObserverCallback;
  readonly targets: Element[];
  readonly observer: ResizeObserver;
  disconnected: boolean;
  trigger(entries?: ResizeObserverEntry[]): void;
}

export interface ResizeObserverStub {
  readonly instances: ResizeObserverInstance[];
  /** Fires callbacks on active observers (all, or those observing `target`). */
  trigger(target?: Element, entries?: ResizeObserverEntry[]): void;
  restore(): void;
}

export function stubResizeObserver(): ResizeObserverStub {
  const original = captureProperty(globalThis, "ResizeObserver");
  const instances: ResizeObserverInstance[] = [];

  class FakeResizeObserver implements ResizeObserver {
    private readonly record: ResizeObserverInstance;

    constructor(callback: ResizeObserverCallback) {
      const record: ResizeObserverInstance = {
        callback,
        targets: [],
        observer: this,
        disconnected: false,
        trigger: (entries: ResizeObserverEntry[] = []) => {
          if (record.disconnected) return;
          callback(entries, this);
        },
      };
      this.record = record;
      instances.push(record);
    }

    observe(target: Element): void {
      if (!this.record.targets.includes(target)) this.record.targets.push(target);
    }

    unobserve(target: Element): void {
      const index = this.record.targets.indexOf(target);
      if (index >= 0) this.record.targets.splice(index, 1);
    }

    disconnect(): void {
      this.record.disconnected = true;
      this.record.targets.length = 0;
    }
  }

  defineGlobal(globalThis, "ResizeObserver", FakeResizeObserver);
  const restore = registerCleanup(() => restoreProperty(globalThis, "ResizeObserver", original));

  return {
    instances,
    trigger(target?: Element, entries: ResizeObserverEntry[] = []) {
      for (const instance of [...instances]) {
        if (instance.disconnected) continue;
        if (target !== undefined && !instance.targets.includes(target)) continue;
        instance.trigger(entries);
      }
    },
    restore,
  };
}
