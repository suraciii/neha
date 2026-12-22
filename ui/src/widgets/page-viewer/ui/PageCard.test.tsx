import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush, onCleanup } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Card, Commands, PageView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/interaction";
import { pageOf } from "@/test/fakeSpace";
import PageCard from "./PageCard";

function pageCard(): Card {
  return { kind: "page", input: { page: "pg1", version: 1 } } as Card;
}

function pageView(overrides: Partial<PageView> = {}): PageView {
  return pageOf({ id: "pg1", title: "Q3 report", current_version: 2, ...overrides });
}

function pageCommands(answer: PageView | (() => Promise<PageView>) = pageView()): Commands {
  return {
    command: vi.fn(async (name: string, args: { page?: string }) => {
      expect(name).toBe("page_show");
      expect(args.page).toBe("pg1");
      return typeof answer === "function" ? await answer() : answer;
    }),
  } as unknown as Commands;
}

function rightClick(target: Element): MouseEvent {
  const event = new MouseEvent("contextmenu", {
    bubbles: true,
    cancelable: true,
    button: 2,
    clientX: 40,
    clientY: 30,
  });
  target.dispatchEvent(event);
  return event;
}

function renderCard(
  options: { commands?: Commands; onOpen?: (page: string) => void; onBubbleMenu?: () => void } = {},
) {
  const onKeyDown = (event: KeyboardEvent) => {
    const press = shortcutFor(event);
    if (press?.id !== "escape" || event.defaultPrevented) return;
    if (closeShortcutLayer()) event.preventDefault();
  };
  document.addEventListener("keydown", onKeyDown);
  const view = render(() => {
    onCleanup(() => document.removeEventListener("keydown", onKeyDown));
    return (
      // biome-ignore lint/a11y/noStaticElementInteractions: this wrapper stands in for a Message bubble to prove the Card's menu never reaches it.
      <div onContextMenu={() => options.onBubbleMenu?.()}>
        <PageCard
          card={pageCard()}
          commands={options.commands ?? pageCommands()}
          pageEvents={0}
          onOpen={options.onOpen ?? (() => {})}
        />
      </div>
    );
  });
  return view;
}

async function cardButton(view: { container: HTMLElement }): Promise<HTMLButtonElement> {
  await waitFor(() => expect(view.container.querySelector("button.page-card")).toBeTruthy());
  const button = view.container.querySelector<HTMLButtonElement>("button.page-card");
  if (!button) throw new Error("no Page card button");
  return button;
}

function menuItem(id: string): HTMLButtonElement {
  const item = document.querySelector<HTMLButtonElement>(`[data-page-menu-action="${id}"]`);
  if (!item) throw new Error(`no Page menu item ${id}`);
  return item;
}

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  document.body.replaceChildren();
  Reflect.deleteProperty(URL, "createObjectURL");
  Reflect.deleteProperty(URL, "revokeObjectURL");
  Reflect.deleteProperty(window, "nehaDesktop");
  window.getSelection()?.removeAllRanges();
  vi.restoreAllMocks();
});

describe("the Page Card menu", () => {
  it("opens its own menu on right-click and opens the Page without reaching a bubble menu", async () => {
    setLocale("en-US");
    const onOpen = vi.fn();
    const onBubbleMenu = vi.fn();
    const view = renderCard({ onOpen, onBubbleMenu });
    const card = await cardButton(view);

    const event = rightClick(card);
    expect(event.defaultPrevented).toBe(true);
    expect(onBubbleMenu).not.toHaveBeenCalled();
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(
      [...document.querySelectorAll<HTMLElement>("[data-page-menu-action]")].map(
        (item) => item.dataset.pageMenuAction,
      ),
    ).toEqual(["open", "export"]);
    flush(() => fireEvent.click(menuItem("open")));
    expect(onOpen).toHaveBeenCalledWith("pg1");
    expect(document.querySelector('[role="menu"]')).toBeNull();
  });

  it("exports the Page's current HTML from the menu and shows a refusal under the Card", async () => {
    setLocale("en-US");
    const requests: string[] = [];
    const saved: Array<{ href: string; name: string }> = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = typeof input === "string" ? input : input instanceof URL ? input.href : input.url;
      requests.push(url);
      return new Response("<html>offline</html>", { status: 200 });
    });
    Object.defineProperty(URL, "createObjectURL", {
      configurable: true,
      value: vi.fn(() => "blob:page-html"),
    });
    Object.defineProperty(URL, "revokeObjectURL", { configurable: true, value: vi.fn() });
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      saved.push({ href: this.href, name: this.download });
    });

    const view = renderCard({
      commands: pageCommands(pageView({ title: "Q3 report: results/partial?" })),
    });
    const card = await cardButton(view);
    flush(() => rightClick(card));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(menuItem("export")));
    await waitFor(() => expect(saved).toHaveLength(1));
    expect(requests).toEqual(["/api/pages/pg1/download"]);
    // A file system refuses the separators and marks in the title.
    expect(saved[0]?.name).toBe("Q3 report results partial.html");
    expect(view.container.querySelector(".page-card__notice")).toBeNull();

    cleanup();
    vi.restoreAllMocks();
    const failed = vi
      .spyOn(globalThis, "fetch")
      .mockImplementation(async () => new Response("not found", { status: 404 }));
    const second = renderCard({ commands: pageCommands(pageView()) });
    const secondCard = await cardButton(second);
    flush(() => rightClick(secondCard));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    flush(() => fireEvent.click(menuItem("export")));
    await waitFor(() =>
      expect(second.container.querySelector(".page-card__notice")?.textContent).toBe(
        "The page could not be downloaded.",
      ),
    );
    expect(second.container.querySelector(".page-card__notice")?.getAttribute("role")).toBe(
      "alert",
    );
    // The current version rides the content fallback for an older Space.
    expect(
      failed.mock.calls.map(([input]) =>
        typeof input === "string" ? input : input instanceof URL ? input.href : input.url,
      ),
    ).toEqual(["/api/pages/pg1/download", "/api/pages/pg1/content?v=2"]);
  });

  it("opens from Shift+F10, returns focus on Escape, and yields to a text selection", async () => {
    setLocale("en-US");
    const onBubbleMenu = vi.fn();
    const view = renderCard({ onBubbleMenu });
    const card = await cardButton(view);

    flush(() => card.focus());
    flush(() => fireEvent.keyDown(card, { key: "F10", shiftKey: true }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    await waitFor(() => expect(document.activeElement?.textContent?.trim()).toBe("Open"));
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(card));

    const title = view.container.querySelector<HTMLElement>(".page-card__title");
    if (!title) throw new Error("no Page title in the Card");
    const range = document.createRange();
    range.selectNodeContents(title);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    const event = rightClick(card);
    expect(event.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
    expect(onBubbleMenu).not.toHaveBeenCalled();
    selection.removeAllRanges();
  });

  it("keeps the menu off a loading or private Card", async () => {
    setLocale("en-US");
    let fail: (reason: unknown) => void = () => {};
    const commands = {
      command: vi.fn(
        () =>
          new Promise<PageView>((_resolve, reject) => {
            fail = reject;
          }),
      ),
    } as unknown as Commands;
    const view = renderCard({ commands });
    await waitFor(() => expect(view.container.querySelector(".page-card--quiet")).toBeTruthy());
    const loadingEvent = rightClick(
      view.container.querySelector<HTMLElement>(".page-card--quiet")!,
    );
    expect(loadingEvent.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();

    flush(() => fail(new Error("private")));
    await waitFor(() => expect(view.container.querySelector(".page-card--private")).toBeTruthy());
    const privateEvent = rightClick(
      view.container.querySelector<HTMLElement>(".page-card--private")!,
    );
    expect(privateEvent.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
  });
});
