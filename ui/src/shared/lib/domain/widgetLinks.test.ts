import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { EntityRefKind, ResolvedEntity } from "@/shared/api";
import { classifyWidgetLink } from "./widgetLink";
import {
  createWidgetLinkController,
  defaultHasUserActivation,
  type WidgetLinkResolver,
} from "./widgetLinks";

const ID = "0190a5b0-1234-7abc-8def-1234567890ab";
const OTHER = "01a2badf-226b-7770-9c89-89afef9eaf16";
const KINDS: EntityRefKind[] = ["thread", "task", "group", "board", "page", "file", "bot"];

function entity(kind: EntityRefKind, id = ID, extra: Partial<ResolvedEntity> = {}): ResolvedEntity {
  return { id, kind, title: `${kind} title`, navigable: true, ...extra };
}

async function ticks(count = 3): Promise<void> {
  for (let index = 0; index < count; index += 1) await Promise.resolve();
}

describe("widget link classification", () => {
  it("classifies all seven entity kinds and safe external links", () => {
    for (const kind of KINDS) {
      expect(classifyWidgetLink(`neha:${kind}/${ID}`)).toEqual({
        kind: "entity",
        raw: `neha:${kind}/${ID}`,
        target: { kind, id: ID },
      });
    }
    expect(classifyWidgetLink("https://example.com/docs?q=1")).toEqual({
      kind: "external",
      raw: "https://example.com/docs?q=1",
      url: "https://example.com/docs?q=1",
    });
    expect(classifyWidgetLink("http://localhost:3000/app")).toMatchObject({
      kind: "external",
      url: "http://localhost:3000/app",
    });
    expect(classifyWidgetLink("http://127.0.0.1:8080/")).toMatchObject({ kind: "external" });
    expect(classifyWidgetLink("http://[::1]:8080/")).toMatchObject({ kind: "external" });
  });

  it("ignores deep links, dangerous schemes, mail, public http, and credentials", () => {
    for (const raw of [
      `neha://thread/${ID}`,
      `neha:user/${ID}`,
      `neha:thread/${ID}?x=1`,
      "javascript:alert(1)",
      "data:text/html,hi",
      "file:///etc/passwd",
      "mailto:user@example.com",
      "http://example.com/insecure",
      "https://user:pass@example.com/",
      "",
      null,
      42,
    ]) {
      expect(classifyWidgetLink(raw), String(raw)).toEqual({ kind: "ignored" });
    }
  });
});

describe("createWidgetLinkController", () => {
  it("resolves and opens every entity kind directly with an active gesture", async () => {
    for (const kind of KINDS) {
      const order: string[] = [];
      const opened: ResolvedEntity[] = [];
      const resolver: WidgetLinkResolver = {
        resolve: vi.fn(async (id, resolvedKind) => {
          order.push("resolve");
          return entity(resolvedKind, id);
        }),
        open: vi.fn((resolved) => {
          order.push("open");
          opened.push(resolved);
        }),
      };
      const controller = createWidgetLinkController({
        resolver: () => resolver,
        beforeOpen: (resolved) => {
          order.push(`beforeOpen:${resolved.kind}`);
        },
        hasUserActivation: () => true,
      });
      controller.handleLink(`neha:${kind}/${ID}`);
      await ticks();
      expect(order, kind).toEqual(["resolve", `beforeOpen:${kind}`, "open"]);
      expect(resolver.resolve, kind).toHaveBeenCalledWith(ID, kind);
      expect(opened, kind).toEqual([entity(kind)]);
      expect(controller.pending(), kind).toBeNull();
      expect(controller.unavailable(), kind).toBe(false);
    }
  });

  it("downgrades a non-gesture entity link to confirmation and opens only after confirm", async () => {
    const resolver: WidgetLinkResolver = {
      resolve: vi.fn(async (id, kind) => entity(kind, id)),
      open: vi.fn(),
    };
    const controller = createWidgetLinkController({
      resolver: () => resolver,
      hasUserActivation: () => false,
    });
    flush(() => controller.handleLink(`neha:thread/${ID}`));
    expect(resolver.resolve).not.toHaveBeenCalled();
    expect(resolver.open).not.toHaveBeenCalled();
    expect(controller.pending()).toEqual({
      kind: "entity",
      raw: `neha:thread/${ID}`,
      target: { kind: "thread", id: ID },
    });
    flush(() => controller.confirmEntity());
    await ticks();
    flush();
    expect(resolver.resolve).toHaveBeenCalledWith(ID, "thread");
    expect(resolver.open).toHaveBeenCalledWith(entity("thread"));
    expect(controller.pending()).toBeNull();
  });

  it("shows the neutral unavailable state for missing, unauthorized, and non-navigable entities", async () => {
    for (const answer of [null, entity("page", ID, { navigable: false })]) {
      const open = vi.fn();
      const controller = createWidgetLinkController({
        resolver: () => ({
          resolve: vi.fn(async () => answer),
          open,
        }),
        hasUserActivation: () => true,
      });
      controller.handleLink(`neha:page/${ID}`);
      await ticks();
      expect(controller.unavailable()).toBe(true);
      expect(controller.pending()).toBeNull();
      expect(open).not.toHaveBeenCalled();
    }

    const noResolver = createWidgetLinkController({
      resolver: () => null,
      hasUserActivation: () => true,
    });
    noResolver.handleLink(`neha:page/${ID}`);
    await ticks();
    expect(noResolver.unavailable()).toBe(true);
  });

  it("keeps only the latest entity click when an earlier resolve finishes later", async () => {
    let finishFirst!: (value: ResolvedEntity) => void;
    const first = new Promise<ResolvedEntity>((done) => {
      finishFirst = done;
    });
    const opened: ResolvedEntity[] = [];
    const resolver: WidgetLinkResolver = {
      resolve: vi.fn((id, kind) =>
        id === ID ? first : Promise.resolve(entity(kind, id, { title: "Second" })),
      ),
      open: vi.fn((resolved) => opened.push(resolved)),
    };
    const controller = createWidgetLinkController({
      resolver: () => resolver,
      hasUserActivation: () => true,
    });
    controller.handleLink(`neha:thread/${ID}`);
    controller.handleLink(`neha:page/${OTHER}`);
    await ticks();
    expect(opened).toEqual([entity("page", OTHER, { title: "Second" })]);
    finishFirst(entity("thread"));
    await ticks();
    expect(opened).toHaveLength(1);
  });

  it("waits for an async beforeOpen and still opens after the host disposes during it", async () => {
    let finishBeforeOpen!: () => void;
    const gate = new Promise<void>((resolve) => {
      finishBeforeOpen = resolve;
    });
    const opened: ResolvedEntity[] = [];
    const controller = createWidgetLinkController({
      resolver: () => ({
        resolve: async (id, kind) => entity(kind, id),
        open: (resolved) => opened.push(resolved),
      }),
      beforeOpen: () => gate,
      hasUserActivation: () => true,
    });
    controller.handleLink(`neha:thread/${ID}`);
    await ticks();
    expect(opened).toEqual([]);
    // The host closes its own viewer while beforeOpen waits; the close
    // unmounts the host and disposes the controller, but this navigation must
    // still finish once the close settles.
    controller.dispose();
    finishBeforeOpen();
    await ticks();
    expect(opened).toEqual([entity("thread")]);
  });

  it("shows external links behind confirmation, ignores unsafe protocols, and resets cleanly", () => {
    const resolve = vi.fn();
    const open = vi.fn();
    const controller = createWidgetLinkController({
      resolver: () => ({ resolve, open }),
      hasUserActivation: () => true,
    });
    flush(() => controller.handleLink("javascript:alert(1)"));
    flush(() => controller.handleLink(`neha://thread/${ID}`));
    expect(controller.pending()).toBeNull();
    expect(controller.unavailable()).toBe(false);

    flush(() => controller.handleLink("https://example.com/report"));
    expect(controller.pending()).toEqual({
      kind: "external",
      url: "https://example.com/report",
    });
    flush(() => controller.dismiss());
    expect(controller.pending()).toBeNull();
    expect(resolve).not.toHaveBeenCalled();
    expect(open).not.toHaveBeenCalled();

    flush(() => controller.handleLink("https://example.com/report"));
    flush(() => controller.reset());
    expect(controller.pending()).toBeNull();
    expect(controller.unavailable()).toBe(false);
  });

  it("reads host transient activation and ignores unavailable activation", () => {
    const descriptor = Object.getOwnPropertyDescriptor(navigator, "userActivation");
    try {
      Object.defineProperty(navigator, "userActivation", {
        configurable: true,
        value: { isActive: true },
      });
      expect(defaultHasUserActivation()).toBe(true);
      Object.defineProperty(navigator, "userActivation", {
        configurable: true,
        value: { isActive: false },
      });
      expect(defaultHasUserActivation()).toBe(false);
      Reflect.deleteProperty(navigator, "userActivation");
      expect(defaultHasUserActivation()).toBe(false);
    } finally {
      if (descriptor) Object.defineProperty(navigator, "userActivation", descriptor);
      else Reflect.deleteProperty(navigator, "userActivation");
    }
  });
});
