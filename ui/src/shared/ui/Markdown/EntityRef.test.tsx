import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { EntityRefKind, ResolvedEntity } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { setTheme } from "@/shared/lib/interaction";
import { resetTooltipModality } from "@/shared/ui/Tooltip";
import { EntityRefProvider, type EntityRefResolution, type EntityRefResolver } from "./EntityRef";
import Markdown from "./Markdown";

const ID = "0190a5b0-1234-7abc-8def-1234567890ab";
const OTHER = "01a2badf-226b-7770-9c89-89afef9eaf16";

afterEach(() => {
  resetTooltipModality();
  cleanup();
  setTheme("light");
  flush(() => setLocale("en-US"));
});

function entity(
  kind: EntityRefKind,
  id: string,
  title: string,
  extra: Partial<ResolvedEntity> = {},
): ResolvedEntity {
  return { id, kind, title, navigable: true, ...extra };
}

function keyOf(id: string, kind?: EntityRefKind): string {
  return kind === undefined ? id : `${kind}:${id}`;
}

function makeResolver(initial: Record<string, EntityRefResolution>) {
  const [resolutions, setResolutions] = createSignal(initial);
  const lookup = vi.fn((id: string, kind?: EntityRefKind): EntityRefResolution => {
    return resolutions()[keyOf(id, kind)] ?? { status: "loading" };
  });
  const open = vi.fn();
  const renderAvatar = vi.fn((resolved: ResolvedEntity) => {
    if (resolved.kind !== "bot") return null;
    return <span data-test-avatar={resolved.id} />;
  });
  const resolver: EntityRefResolver = { lookup, open, renderAvatar };
  return { resolver, lookup, open, renderAvatar, setResolutions };
}

function renderWith(text: string, resolver: EntityRefResolver, onParentClick?: () => void) {
  return render(() => (
    // biome-ignore lint/a11y/noStaticElementInteractions: the wrapper deliberately checks that a reference click does not bubble.
    // biome-ignore lint/a11y/useKeyWithClickEvents: the wrapper only observes bubbled pointer and click events.
    <div onClick={onParentClick} onPointerDown={onParentClick}>
      <EntityRefProvider value={resolver}>
        <Markdown text={text} />
      </EntityRefProvider>
    </div>
  ));
}

function resolvedMap(entities: ResolvedEntity[]): Record<string, EntityRefResolution> {
  const map: Record<string, EntityRefResolution> = {};
  for (const current of entities) {
    const resolution: EntityRefResolution = { status: "resolved", entity: current };
    map[keyOf(current.id, current.kind)] = resolution;
    map[current.id] = resolution;
  }
  return map;
}

function refButtons(root: ParentNode): HTMLButtonElement[] {
  return [...root.querySelectorAll("button")].filter((button): button is HTMLButtonElement =>
    button.classList.contains("md-ref"),
  );
}

function iconHref(element: Element): string {
  return element.querySelector("use")?.getAttribute("href") ?? "";
}

function focusTooltip(button: HTMLElement): HTMLElement | null {
  fireEvent.keyDown(document, { key: "Tab" });
  button.focus();
  flush();
  return document.querySelector<HTMLElement>('[role="tooltip"]');
}

describe("Markdown inline entity references", () => {
  it("renders all seven kinds with their no-border visual shapes and Bot ink", () => {
    const picture = { engine: "grokbot", shape: "blob", gaze: "up", colour: "green" } as const;
    const entities = [
      entity("thread", ID, "Topic title", { subtitle: "neha-dev" }),
      entity("group", ID, "Group name"),
      entity("task", ID, "Task title"),
      entity("board", ID, "Board name"),
      entity("page", ID, "Page title", { subtitle: "v3" }),
      entity("file", ID, "photo.png", { media_type: "image/png" }),
      entity("file", OTHER, "archive.zip", { media_type: "application/zip" }),
      entity("bot", ID, "Seeker", { bot_picture: picture }),
    ];
    const { resolver, renderAvatar } = makeResolver(resolvedMap(entities));
    const text = [
      `[Thread alias](neha:thread/${ID})`,
      `[Group alias](neha:group/${ID})`,
      `[Task alias](neha:task/${ID})`,
      `[Board alias](neha:board/${ID})`,
      `[Page alias](neha:page/${ID})`,
      `[File alias](neha:file/${ID})`,
      `[Zip alias](neha:file/${OTHER})`,
      `[Bot alias](neha:bot/${ID})`,
    ].join(" ");
    const view = renderWith(text, resolver);
    const buttons = view.getAllByRole<HTMLButtonElement>("button");
    expect(refButtons(view.container)).toHaveLength(8);
    expect(buttons).toHaveLength(8);
    expect(view.container.querySelectorAll("a")).toHaveLength(0);
    expect(buttons.every((button) => button.type === "button")).toBe(true);
    expect(buttons.every((button) => button.getAttribute("title") === null)).toBe(true);
    expect(
      buttons.every((button) => !/(?:badge|status|state|tag|pill|chip)/i.test(button.className)),
    ).toBe(true);

    const thread = view.getByRole<HTMLButtonElement>("button", { name: /Topic title/ });
    const group = view.getByRole<HTMLButtonElement>("button", { name: /Group name/ });
    const task = view.getByRole<HTMLButtonElement>("button", { name: /Task title/ });
    const board = view.getByRole<HTMLButtonElement>("button", { name: /Board name/ });
    const page = view.getByRole<HTMLButtonElement>("button", { name: /Page title/ });
    const file = view.getByRole<HTMLButtonElement>("button", { name: /photo\.png/ });
    const zip = view.getByRole<HTMLButtonElement>("button", { name: /archive\.zip/ });
    const bot = view.getByRole<HTMLButtonElement>("button", { name: /Seeker/ });

    expect(thread.classList.contains("md-ref--topic")).toBe(true);
    expect(thread.querySelector('span[aria-hidden="true"]')?.textContent).toBe("#");
    expect(thread.textContent).toBe("#Topic title");
    expect(group.classList.contains("md-ref--topic")).toBe(true);
    expect(group.querySelector('span[aria-hidden="true"]')?.textContent).toBe("#");

    expect(iconHref(task).endsWith("#i-tasks")).toBe(true);
    expect(iconHref(board).endsWith("#i-kanban")).toBe(true);
    expect(iconHref(page).endsWith("#i-presentation")).toBe(true);
    expect(iconHref(file).endsWith("#i-image")).toBe(true);
    expect(iconHref(zip).endsWith("#i-file")).toBe(true);
    expect(task.textContent).toBe("Task title");
    expect(task.classList.contains("md-ref--topic")).toBe(false);
    expect(task.classList.contains("md-ref--bot")).toBe(false);

    expect(bot.classList.contains("md-ref--bot")).toBe(true);
    expect(bot.classList.contains("md-ref--bot-green")).toBe(true);
    expect(bot.textContent).toBe("Seeker");
    const avatar = bot.querySelector("[data-test-avatar]");
    expect(avatar).toBeTruthy();
    expect(avatar?.parentElement?.classList.contains("md-ref__bav")).toBe(true);
    expect(renderAvatar).toHaveBeenCalledWith(entities[7]);
  });

  it("shows the authoritative title over an alias and fills an empty label", () => {
    const entities = [
      entity("thread", ID, "Live thread"),
      entity("page", OTHER, "Live page"),
      entity("task", ID, ""),
      entity("task", OTHER, ""),
    ];
    const { resolver } = makeResolver(resolvedMap(entities));
    const view = renderWith(
      `[](neha:thread/${ID}) [Alias](neha:thread/${ID}) [](neha:page/${OTHER}) [](neha:task/${ID}) [Custom label](neha:task/${OTHER})`,
      resolver,
    );
    const buttons = view.getAllByRole<HTMLButtonElement>("button");
    expect(buttons.map((button) => button.textContent)).toEqual([
      "#Live thread",
      "#Live thread",
      "Live page",
      "Task",
      "Custom label",
    ]);
    expect(view.container.textContent).not.toContain("Alias");
  });

  it("keeps loading, missing, UUID-labelled, and non-navigable references quiet and clickable-free", () => {
    const entities = [entity("bot", OTHER, "Group-only Bot", { navigable: false })];
    const { resolver, open } = makeResolver({
      ...resolvedMap(entities),
      [keyOf(ID, "thread")]: { status: "loading" },
      [keyOf(OTHER, "page")]: { status: "missing" },
    });
    const view = renderWith(
      [
        `[Waiting](neha:thread/${ID})`,
        `[](neha:file/${ID})`,
        `[Alias](neha:page/${OTHER})`,
        `[](neha:page/${OTHER})`,
        `[${OTHER}](neha:page/${OTHER})`,
        `[Bot](neha:bot/${OTHER})`,
      ].join(" "),
      resolver,
    );
    expect(refButtons(view.container)).toHaveLength(0);
    const waiting = view.getByText("Waiting");
    const fileLabel = view.getByText("File");
    expect(waiting.tagName).toBe("SPAN");
    expect(waiting.classList.contains("md-ref--pending")).toBe(true);
    expect(fileLabel.classList.contains("md-ref--pending")).toBe(true);
    expect(waiting.getAttribute("title")).toBeNull();

    const alias = view.getByText("Alias");
    const unavailableWords = view.getAllByText("Unavailable content");
    const groupOnly = view.getByText("Group-only Bot");
    expect(unavailableWords).toHaveLength(2);
    for (const node of [alias, ...unavailableWords, groupOnly]) {
      expect(node.tagName).toBe("SPAN");
      expect(node.classList.contains("md-ref--unavailable")).toBe(true);
      expect(node.classList.contains("md-ref--topic")).toBe(false);
      expect(node.classList.contains("md-ref--bot")).toBe(false);
    }
    expect(
      [...view.container.querySelectorAll("use")].some((use) =>
        (use.getAttribute("href") ?? "").includes("lock"),
      ),
    ).toBe(false);
    expect(view.container.querySelectorAll("[data-test-avatar]")).toHaveLength(0);
    for (const node of [alias, ...unavailableWords, groupOnly]) {
      fireEvent.click(node);
    }
    expect(open).not.toHaveBeenCalled();
  });

  it("never exposes a neha URI label while loading, missing, or without a provider", () => {
    const { resolver } = makeResolver({
      [keyOf(ID, "thread")]: { status: "loading" },
      [keyOf(OTHER, "page")]: { status: "missing" },
    });
    const view = renderWith(
      [
        `[neha:thread/${ID}](neha:thread/${ID})`,
        `[NEHA:page/${OTHER}](neha:page/${OTHER})`,
        `[neha:task/${OTHER}](neha:task/${OTHER})`,
      ].join(" "),
      resolver,
    );
    expect(view.container.textContent?.toLowerCase()).not.toContain("neha:");
    expect(view.getByText("Thread").classList.contains("md-ref--pending")).toBe(true);
    expect(view.getByText("Unavailable content").classList.contains("md-ref--unavailable")).toBe(
      true,
    );
    expect(view.getByText("Task").classList.contains("md-ref--pending")).toBe(true);

    cleanup();
    const standalone = render(() => <Markdown text={`[neha:thread/${ID}](neha:thread/${ID})`} />);
    expect(standalone.container.textContent).toBe("Thread");
  });

  it("reacts when a lookup moves from loading to resolved, for explicit and bare references", () => {
    const { resolver, setResolutions, lookup } = makeResolver({
      [keyOf(ID, "thread")]: { status: "loading" },
      [OTHER]: { status: "loading" },
    });
    const view = renderWith(`[Alias](neha:thread/${ID}) and bare ${OTHER}`, resolver);
    expect(refButtons(view.container)).toHaveLength(0);
    expect(view.getByText("Alias").classList.contains("md-ref--pending")).toBe(true);
    expect(view.container.textContent).toContain(OTHER);
    expect(lookup).toHaveBeenCalledWith(OTHER);

    flush(() =>
      setResolutions({
        ...resolvedMap([entity("thread", ID, "Live thread"), entity("task", OTHER, "Bare task")]),
      }),
    );
    const buttons = refButtons(view.container);
    expect(buttons.map((button) => button.textContent)).toEqual(["#Live thread", "Bare task"]);
    expect(view.container.textContent).not.toContain(OTHER);
    expect(iconHref(buttons[1] ?? view.container).endsWith("#i-tasks")).toBe(true);
  });

  it("only upgrades bare UUIDv7 in prose and never inside code, links, images, or HTML", () => {
    const v4 = "0190a5b0-1234-4abc-8def-1234567890ab";
    const uppercase = ID.toUpperCase();
    const { resolver, lookup } = makeResolver(
      resolvedMap([
        entity("thread", ID, "Prose thread"),
        entity("task", OTHER, "Nested task"),
        entity("page", v4, "Should not upgrade"),
        entity("page", uppercase, "Should not upgrade"),
      ]),
    );
    const view = renderWith(
      [
        `Prose ${ID} and *nested ${OTHER}*.`,
        "",
        `\`code ${ID}\``,
        "",
        "```text",
        `fence ${ID}`,
        "```",
        "",
        `[label ${ID}](https://example.com/${ID}) and ![alt ${ID}](https://example.com/x.png)`,
        "",
        `<span data-id="${ID}"></span>`,
        "",
        `${v4} ${uppercase} ${ID}f ${ID}-x`,
      ].join("\n"),
      resolver,
    );
    const refs = refButtons(view.container);
    expect(refs.map((node) => node.textContent)).toEqual(["#Prose thread", "Nested task"]);
    const inline = view.getByText(`code ${ID}`);
    expect(inline.tagName).toBe("CODE");
    expect(inline.classList.contains("md-inline-code")).toBe(true);
    expect(view.container.querySelector("pre")?.textContent).toContain(`fence ${ID}`);
    const link = view.getByRole("link", { name: `label ${ID}` });
    expect(link.textContent).toBe(`label ${ID}`);
    expect(link.querySelector("button")).toBeNull();
    expect(view.getByText(`alt ${ID}`)).toBeTruthy();
    expect(view.container.textContent).toContain(`data-id="${ID}"`);
    expect(view.container.textContent).toContain(v4);
    expect(view.container.textContent).toContain(uppercase);
    expect(view.container.textContent).toContain(`${ID}f`);
    expect(view.container.textContent).toContain(`${ID}-x`);
    const askedIds = lookup.mock.calls.map(([id]) => id);
    expect(askedIds).not.toContain(v4);
    expect(askedIds).not.toContain(uppercase);
  });

  it("upgrades a bare id in a plain single-paragraph historical Message and preserves newlines", () => {
    const { resolver } = makeResolver(resolvedMap([entity("thread", ID, "Historical thread")]));
    const view = renderWith(`first line\n原本在 ${ID} 里推进`, resolver);
    const paragraph = view.container.querySelector("p");
    expect(paragraph?.classList.contains("chat__text--markdown")).toBe(false);
    expect(paragraph?.textContent).toBe("first line\n原本在 #Historical thread 里推进");
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: /Historical thread/ }).textContent,
    ).toBe("#Historical thread");

    cleanup();
    const missing = makeResolver({});
    const untouched = renderWith(`first line\n原本在 ${ID} 里推进`, missing.resolver);
    expect(untouched.container.querySelector("p")?.textContent).toBe(
      `first line\n原本在 ${ID} 里推进`,
    );
    expect(refButtons(untouched.container)).toHaveLength(0);
  });

  it("caps bare UUIDv7 upgrades at sixteen across all lines of one Message", () => {
    const ids = Array.from(
      { length: 40 },
      (_, index) => `0190a5b0-1234-7abc-8def-${(index + 1).toString(16).padStart(12, "0")}`,
    );
    const text = ids.map((id, index) => `Line ${index + 1} ${id}`).join("\n\n");
    const entities = ids.map((id, index) => entity("thread", id, `Topic ${index + 1}`));
    const { resolver, lookup } = makeResolver(resolvedMap(entities));
    const view = renderWith(text, resolver);
    expect(refButtons(view.container)).toHaveLength(16);
    const asked = new Set(lookup.mock.calls.map(([id]) => id));
    expect(asked.size).toBe(16);
    expect(asked.has(ids[16] ?? "")).toBe(false);
    expect(view.container.textContent).toContain(ids[39] ?? "");
    expect(view.container.textContent).not.toContain("Topic 17");
  });

  it("opens the resolved entity on click without navigation or bubbling", () => {
    const target = entity("thread", ID, "Topic title");
    const { resolver, open } = makeResolver(resolvedMap([target]));
    const parent = vi.fn();
    const view = renderWith(`[Alias](neha:thread/${ID})`, resolver, parent);
    const button = view.getByRole<HTMLButtonElement>("button", { name: /Topic title/ });
    expect(button.getAttribute("href")).toBeNull();
    expect(button.querySelector("a")).toBeNull();
    fireEvent.pointerDown(button);
    fireEvent.click(button);
    expect(open).toHaveBeenCalledTimes(1);
    expect(open).toHaveBeenCalledWith(target);
    expect(parent).not.toHaveBeenCalled();
  });

  it("shows a single-line incremental tooltip that never repeats the title", () => {
    const picture = { engine: "vermilion" } as const;
    const entities = [
      entity("thread", ID, "Group pages", { subtitle: "neha-dev" }),
      entity("task", OTHER, "Ship it"),
      entity("page", ID, "Design v3", { subtitle: "v3" }),
      entity("file", OTHER, "report.pdf", { subtitle: "PDF" }),
      entity("group", ID, "neha-dev", { subtitle: "5 members" }),
      entity("board", OTHER, "Q1 release"),
      entity("bot", ID, "Seeker", { bot_picture: picture }),
    ];
    const { resolver } = makeResolver(resolvedMap(entities));
    const view = renderWith(
      [
        `[t](neha:thread/${ID})`,
        `[k](neha:task/${OTHER})`,
        `[p](neha:page/${ID})`,
        `[f](neha:file/${OTHER})`,
        `[g](neha:group/${ID})`,
        `[b](neha:board/${OTHER})`,
        `[a](neha:bot/${ID})`,
      ].join(" "),
      resolver,
    );
    const buttons = view.getAllByRole<HTMLButtonElement>("button");
    const expected = [
      "Thread · neha-dev",
      "Task · Open task",
      "Page · v3",
      "File · PDF",
      "Group · Open group",
      "Board · Open board",
      "Bot · Open chat",
    ];
    for (const [index, button] of buttons.entries()) {
      const tooltip = focusTooltip(button);
      expect(tooltip?.textContent).toBe(expected[index]);
      expect(tooltip?.textContent).not.toContain(entities[index]?.title ?? "");
      expect(tooltip?.textContent).not.toContain("\n");
      fireEvent.blur(button);
      flush();
      expect(document.querySelector('[role="tooltip"]')).toBeNull();
    }
  });

  it("marks an archived entity at the end of its tooltip without changing the open target", () => {
    const archivedThread = entity("thread", ID, "Archived topic", {
      subtitle: "neha-dev",
      archived: true,
    });
    const archivedTask = entity("task", OTHER, "Archived task", { archived: true });
    const activeTask = entity("task", ID, "Active task");
    const { resolver, open } = makeResolver(
      resolvedMap([archivedThread, archivedTask, activeTask]),
    );
    const view = renderWith(
      [`[t](neha:thread/${ID})`, `[k](neha:task/${OTHER})`, `[a](neha:task/${ID})`].join(" "),
      resolver,
    );
    const buttons = view.getAllByRole<HTMLButtonElement>("button");
    expect(focusTooltip(buttons[0]!)?.textContent).toBe("Thread · neha-dev · Archived");
    fireEvent.blur(buttons[0]!);
    flush();
    expect(focusTooltip(buttons[1]!)?.textContent).toBe("Task · Open task · Archived");
    fireEvent.blur(buttons[1]!);
    flush();
    expect(focusTooltip(buttons[2]!)?.textContent).toBe("Task · Open task");
    fireEvent.click(buttons[0]!);
    expect(open).toHaveBeenCalledWith(archivedThread);
  });

  it("degrades to safe plain text with no provider and leaves refused neha URIs refused", () => {
    const view = render(() => (
      <Markdown
        text={`[Alias](neha:thread/${ID}) [](neha:page/${ID}) and ${ID} [bad](neha://thread/${ID})`}
      />
    ));
    expect(refButtons(view.container)).toHaveLength(0);
    expect(view.container.querySelectorAll("button")).toHaveLength(0);
    expect(view.container.querySelectorAll("a")).toHaveLength(0);
    expect(view.container.textContent).not.toContain("neha:");
    expect(view.container.textContent).toContain("Alias");
    expect(view.container.textContent).toContain("Page");
    expect(view.container.textContent).toContain(ID);
    const refused = view.getByText("bad");
    expect(refused.tagName).toBe("SPAN");
    expect(refused.classList.contains("md-link-refused")).toBe(true);

    cleanup();
    const { resolver, lookup } = makeResolver({});
    const withProvider = renderWith(`[bad](neha://thread/${ID})`, resolver);
    const refusedWithProvider = withProvider.getByText("bad");
    expect(refusedWithProvider.classList.contains("md-link-refused")).toBe(true);
    expect(refButtons(withProvider.container)).toHaveLength(0);
    expect(lookup).not.toHaveBeenCalled();
  });

  it("renders an entity link reference through the same resolver and does not linkify its label", () => {
    const target = entity("thread", ID, "Reference thread");
    const { resolver } = makeResolver(resolvedMap([target]));
    const view = renderWith(
      `[Alias][ref]\n\n[ref]: neha:thread/${ID}\n\n[${ID}][safe]\n\n[safe]: https://example.com`,
      resolver,
    );
    const button = view.getByRole<HTMLButtonElement>("button", { name: /Reference thread/ });
    expect(button.textContent).toBe("#Reference thread");
    const link = view.getByRole("link");
    expect(link.textContent).toBe(ID);
    expect(link.querySelector("button")).toBeNull();
    expect(refButtons(view.container)).toHaveLength(1);
  });
});
