import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import GroupMentionText from "@/pages/chat/ui/chat/GroupMentionText";
import type { EntityRefKind, ResolvedEntity } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { setSpaceExternalOrigin } from "@/shared/lib/domain";
import { resetTooltipModality } from "@/shared/ui/Tooltip";
import { EntityRefProvider, type EntityRefResolution, type EntityRefResolver } from "./EntityRef";
import InlineEntityText from "./InlineEntityText";
import Markdown from "./Markdown";

const ID = "0190a5b0-1234-7abc-8def-1234567890ab";
const CHAT = "01a2badf-226b-7770-9c89-89afef9eaf16";
const ORIGIN = "https://neha.example";
const URL = `${ORIGIN}/?chat=${CHAT}&thread=${ID}`;

afterEach(() => {
  resetTooltipModality();
  cleanup();
  setSpaceExternalOrigin(null);
  flush(() => setLocale("en-US"));
});

function entity(kind: EntityRefKind, id: string, title: string): ResolvedEntity {
  return { id, kind, title, navigable: true };
}

function makeResolver(initial: Record<string, EntityRefResolution>) {
  const [resolutions, setResolutions] = createSignal(initial);
  const lookup = vi.fn((id: string, kind?: EntityRefKind): EntityRefResolution => {
    return resolutions()[kind === undefined ? id : `${kind}:${id}`] ?? { status: "loading" };
  });
  const open = vi.fn();
  const resolver: EntityRefResolver = { lookup, open };
  return { resolver, lookup, open, setResolutions };
}

describe("InlineEntityText", () => {
  it("shows safe labels and the kind word first, then the authoritative title for all three forms", () => {
    const { resolver, setResolutions } = makeResolver({
      [`thread:${ID}`]: { status: "loading" },
    });
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <InlineEntityText
          text={`[这次的改动](neha:thread/${ID}) ${URL} neha:thread/${ID}`}
          allowedOrigins={[ORIGIN]}
        />
      </EntityRefProvider>
    ));
    expect(view.getByText("这次的改动")).toBeTruthy();
    expect(view.getAllByText("Thread")).toHaveLength(2);
    expect(view.container.querySelectorAll("button")).toHaveLength(0);
    expect(view.container.textContent).not.toContain("neha:");

    flush(() =>
      setResolutions({
        [`thread:${ID}`]: { status: "resolved", entity: entity("thread", ID, "权威标题") },
      }),
    );
    const buttons = view.getAllByRole<HTMLButtonElement>("button", { name: /权威标题/ });
    expect(buttons).toHaveLength(3);
    expect(buttons.every((button) => button.textContent === "#权威标题")).toBe(true);
  });

  it("degrades unreadable bare links to quiet unavailable text without a UUID or button", () => {
    const { resolver, open } = makeResolver({
      [`thread:${ID}`]: { status: "missing" },
    });
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <InlineEntityText
          text={`[安全标签](neha:thread/${ID}) ${URL} neha:thread/${ID}`}
          allowedOrigins={[ORIGIN]}
        />
      </EntityRefProvider>
    ));
    expect(view.container.querySelectorAll("button")).toHaveLength(0);
    expect(view.getByText("安全标签")).toBeTruthy();
    expect(view.getAllByText("Unavailable content")).toHaveLength(2);
    expect(view.container.textContent).not.toContain(ID);
    expect(view.container.textContent?.toLowerCase()).not.toContain("neha:");
    expect(view.container.querySelectorAll("use")).toHaveLength(0);
    fireEvent.click(view.getByText("安全标签"));
    expect(open).not.toHaveBeenCalled();
  });

  it("degrades to the original text without a resolver and keeps code verbatim", () => {
    const raw = `see \`neha:thread/${ID}\` and ${URL}`;
    const standalone = render(() => <InlineEntityText text={raw} allowedOrigins={[ORIGIN]} />);
    expect(standalone.container.textContent).toBe(raw);
    expect(standalone.container.querySelectorAll("button")).toHaveLength(0);
    cleanup();

    const { resolver } = makeResolver({
      [`thread:${ID}`]: { status: "resolved", entity: entity("thread", ID, "实时标题") },
    });
    const fence = `\`\`\`\n${URL}\n\`\`\``;
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <InlineEntityText text={`${fence}\n${URL}`} allowedOrigins={[ORIGIN]} />
      </EntityRefProvider>
    ));
    expect(view.container.querySelectorAll("button")).toHaveLength(1);
    expect(view.container.textContent).toContain(fence);
  });

  it("turns a Bot Markdown same-origin link into an SPA reference instead of an external anchor", async () => {
    setSpaceExternalOrigin(ORIGIN);
    const target = entity("thread", ID, "同源话题");
    const { resolver, open } = makeResolver({
      [`thread:${ID}`]: { status: "resolved", entity: target },
    });
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <Markdown text={`[标签](${URL})`} />
      </EntityRefProvider>
    ));
    const button = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: /同源话题/ }),
    );
    expect(view.container.querySelectorAll("a")).toHaveLength(0);
    fireEvent.click(button);
    expect(open).toHaveBeenCalledWith(target);
  });

  it("combines verified @mentions with linkified prose without parsing twice", () => {
    setSpaceExternalOrigin(ORIGIN);
    const { resolver } = makeResolver({
      [`thread:${ID}`]: { status: "resolved", entity: entity("thread", ID, "群话题") },
    });
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <GroupMentionText text={`@Scout 看下 ${URL}`} bots={[{ name: "Scout" }]} linkify />
      </EntityRefProvider>
    ));
    expect(view.getByText("@Scout")).toBeTruthy();
    expect(view.container.querySelectorAll("button")).toHaveLength(1);
    expect(view.getByRole("button", { name: /群话题/ }).textContent).toBe("#群话题");
    cleanup();

    const plain = render(() => (
      <EntityRefProvider value={resolver}>
        <GroupMentionText text={`@Scout 看下 ${URL}`} bots={[{ name: "Scout" }]} />
      </EntityRefProvider>
    ));
    expect(plain.container.querySelectorAll("button")).toHaveLength(0);
    expect(plain.container.textContent).toContain(URL);
  });

  it("recomputes same-origin links when the Space external origin arrives later", async () => {
    const { resolver } = makeResolver({
      [`thread:${ID}`]: { status: "resolved", entity: entity("thread", ID, "异步话题") },
    });
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <InlineEntityText text={URL} />
      </EntityRefProvider>
    ));
    expect(view.container.querySelectorAll("button")).toHaveLength(0);
    expect(view.container.textContent).toBe(URL);
    flush(() => setSpaceExternalOrigin(ORIGIN));
    const button = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: /异步话题/ }),
    );
    expect(button.textContent).toBe("#异步话题");
  });

  it("never leaks a bare same-origin Bot URL while loading or unavailable", async () => {
    setSpaceExternalOrigin(ORIGIN);
    const { resolver, setResolutions } = makeResolver({
      [`thread:${ID}`]: { status: "loading" },
    });
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <Markdown text={`${URL} [标签](${URL})`} />
      </EntityRefProvider>
    ));
    expect(view.getByText("Thread")).toBeTruthy();
    expect(view.getByText("标签")).toBeTruthy();
    expect(view.container.textContent).not.toContain(URL);
    expect(view.container.textContent).not.toContain(ID);
    flush(() =>
      setResolutions({
        [`thread:${ID}`]: { status: "missing" },
      }),
    );
    expect(view.getByText("Unavailable content")).toBeTruthy();
    expect(view.getByText("标签")).toBeTruthy();
    expect(view.container.textContent).not.toContain(URL);
    expect(view.container.textContent).not.toContain(ID);
  });

  it("keeps escaped Markdown text literal instead of re-parsing it", () => {
    setSpaceExternalOrigin(ORIGIN);
    const { resolver } = makeResolver({
      [`thread:${ID}`]: { status: "resolved", entity: entity("thread", ID, "实时标题") },
    });
    const view = render(() => (
      <EntityRefProvider value={resolver}>
        <Markdown text={`\\\`foo\\\` and \\[label\\](neha:thread/${ID})`} />
      </EntityRefProvider>
    ));
    expect(view.container.textContent).toContain("`foo`");
    expect(view.container.textContent).toContain(`[label](neha:thread/${ID})`);
    expect(view.container.querySelectorAll("p span")).toHaveLength(0);
    expect(view.container.querySelectorAll("button")).toHaveLength(0);
  });
});
