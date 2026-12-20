import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, PackageView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import PluginBotAccessView, { type PluginBotAccessViewProps } from "./PluginBotAccessView";

const page: PackageView = {
  plugin: "g1",
  enabled: true,
  name: "search",
  version: "1.0.0",
  description: null,
  author: null,
  homepage: null,
  digest: "sha256:1",
  commit: null,
  source: "https://index.example.com/search",
  engines: null,
  compatible: true,
  icon: null,
  preview: null,
  servers: [
    {
      server: "s1",
      name: "Search",
      transport: "streamable-http",
      url: "https://mcp.example.com/search",
      command: null,
    },
  ],
  skills: [{ skill: "k1", name: "Search skill", description: "Searches." }],
  skipped: [],
};

function bot(id: string, owner = "u1", mcps: string[] = [], skills: string[] = []): Bot {
  return { id, name: `Bot ${id}`, owner, mcps, skills } as Bot;
}

function owned(ids: string[], enabled: string[] = []): Bot[] {
  return ids.map((id) => (enabled.includes(id) ? bot(id, "u1", ["s1"], ["k1"]) : bot(id, "u1")));
}

function renderView(overrides: Partial<PluginBotAccessViewProps> = {}) {
  const onSet = vi.fn(async () => true);
  const onEnableAll = vi.fn(async () => true);
  const bots = overrides.bots ?? owned(["b1", "b2"]);
  const props: PluginBotAccessViewProps = {
    package: page,
    bots,
    allBots: bots,
    busy: false,
    error: null,
    onSet,
    onEnableAll,
    ...overrides,
  };
  const view = render(() => <PluginBotAccessView {...props} />);
  flush();
  return { view, onSet, onEnableAll };
}

afterEach(() => setLocale("en-US"));

describe("PluginBotAccessView", () => {
  it("lists only its own Bots with one whole-package switch and no second state line", async () => {
    const bots = owned(["b1", "b2"]);
    const { view, onSet } = renderView({ bots, allBots: [...bots, bot("other", "u2")] });
    const rows = view.container.querySelectorAll<HTMLElement>("[data-plugin-bot]");
    expect([...rows].map((row) => row.getAttribute("data-plugin-bot"))).toEqual(["b1", "b2"]);
    const first = rows[0];
    if (!first) throw new Error("no first bot row");
    expect(first.querySelector(".plugin-bot__state")).toBeNull();
    expect(first.textContent).toBe("Bot b1");
    const input = first.querySelector<HTMLInputElement>('input[type="checkbox"]');
    if (!input) throw new Error("no bot switch");
    expect(input.checked).toBe(false);
    flush(() => fireEvent.click(input));
    await waitFor(() => expect(onSet).toHaveBeenCalledWith("b1", true));
    expect(input.checked).toBe(true);
  });

  it("offers Enable all only while some owned Bot is missing the package", () => {
    const partial = renderView({ bots: owned(["b1", "b2"], ["b1"]) });
    const button = [...partial.view.container.querySelectorAll<HTMLButtonElement>("button")].find(
      (known) => known.textContent?.trim() === "Enable all",
    );
    expect(button).toBeTruthy();
    flush(() => fireEvent.click(button as HTMLButtonElement));
    expect(partial.onEnableAll).toHaveBeenCalledOnce();

    const all = renderView({ bots: owned(["b1", "b2"], ["b1", "b2"]) });
    expect(
      [...all.view.container.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Enable all",
      ),
    ).toBe(false);

    const solo = renderView({ bots: owned(["b1"]) });
    expect(
      [...solo.view.container.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Enable all",
      ),
    ).toBe(false);
  });

  it("shows the next step when the reader owns no Bot", () => {
    const { view } = renderView({ bots: [], allBots: [] });
    const none = view.container.querySelector("[data-bots-none]");
    expect(none?.textContent).toContain("No Bots yet");
    expect(none?.textContent).toContain(
      "Create a Bot, then come back to enable this plugin for it.",
    );
  });

  it("adds search only past seven Bots, hides Enable all while searching, and clears an empty result", async () => {
    const many = owned(Array.from({ length: 8 }, (_, index) => `b${index + 1}`));
    const { view, onEnableAll } = renderView({ bots: many });
    const search = view.container.querySelector<HTMLInputElement>('input[name="bots_search"]');
    if (!search) throw new Error("no bot search input");
    expect(document.activeElement).not.toBe(search);
    const allButton = () =>
      [...view.container.querySelectorAll<HTMLButtonElement>("button")].find(
        (known) => known.textContent?.trim() === "Enable all",
      );
    expect(allButton()).toBeTruthy();

    flush(() => fireEvent.input(search, { target: { value: "Bot b1" } }));
    expect(allButton()).toBeUndefined();
    expect(view.container.querySelectorAll("[data-plugin-bot]")).toHaveLength(1);
    expect(view.container.querySelector('[data-plugin-bot="b1"]')).toBeTruthy();

    flush(() => fireEvent.input(search, { target: { value: "nothing-matches" } }));
    expect(view.container.querySelector("[data-plugin-bot]")).toBeNull();
    expect(view.container.textContent).toContain("No matching Bots");
    const clear = [...view.container.querySelectorAll<HTMLButtonElement>("button")].find(
      (known) => known.textContent?.trim() === "Clear search",
    );
    if (!clear) throw new Error("no clear search button");
    flush(() => fireEvent.click(clear));
    expect(search.value).toBe("");
    expect(view.container.querySelectorAll("[data-plugin-bot]")).toHaveLength(8);
    expect(allButton()).toBeTruthy();
    expect(onEnableAll).not.toHaveBeenCalled();
  });

  it("keeps a refused write retryable from the authoritative list", async () => {
    const onSet = vi.fn().mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    const { view } = renderView({
      bots: owned(["b1"]),
      error: "The Space refused this Bot change.",
      onSet,
    });
    const checkbox = view.container.querySelector<HTMLInputElement>('input[type="checkbox"]');
    if (!checkbox) throw new Error("no bot switch");
    flush(() => fireEvent.click(checkbox));
    await waitFor(() => expect(onSet).toHaveBeenCalledTimes(1));
    const retry = [...view.container.querySelectorAll<HTMLButtonElement>("button")].find(
      (known) => known.textContent?.trim() === "Try again",
    );
    if (!retry) throw new Error("no retry button");
    flush(() => fireEvent.click(retry));
    await waitFor(() => expect(onSet).toHaveBeenCalledTimes(2));
  });
});
