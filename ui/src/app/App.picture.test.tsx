// A Bot's picture: the client draws it through the avatar engine registry,
// so the same Bot wears the same picture in the Chat list, the Chat header,
// and its empty state, and the owner changes it through the picture dialog.
import { cleanup, fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { space } from "@/test/fakeSpace";
import { element, openBotPanel, openChat, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function pictureOf(
  node: Element,
):
  | { engine: "gummy"; material: string }
  | { engine: "grokbot"; colour: string; shape: string; gaze: string } {
  const engine = node.getAttribute("data-avatar-engine");
  if (engine === "gummy") {
    const material = node.querySelector(".bav__art--gummy")?.getAttribute("data-gummy-material");
    if (!material) throw new Error("the node is not a Bot picture");
    return { engine: "gummy", material };
  }
  const colour = Array.from(node.classList).find((name) => name.startsWith("bav-c--"));
  const svg = node.querySelector("svg[data-grokbot-shape]");
  const shape = svg?.getAttribute("data-grokbot-shape") ?? null;
  const gaze = svg?.getAttribute("data-grokbot-gaze") ?? null;
  if (engine !== "grokbot" || !colour || shape === null || gaze === null) {
    throw new Error("the node is not a Bot picture");
  }
  return { engine: "grokbot", colour, shape, gaze };
}

describe("Bot pictures", () => {
  it("draws the same picture wherever a Bot appears", async () => {
    const view = await openChat();

    const header = element(view, ".chat__head .bav");
    const row = element(view, ".roster__row.is-active .bav");
    const empty = element(view, ".chat__empty-avatar .bav");

    const picture = pictureOf(header);
    expect(pictureOf(row)).toEqual(picture);
    expect(pictureOf(empty)).toEqual(picture);
  });

  it("keeps a chosen picture in the header, row, and empty state", async () => {
    space.bot.picture = { engine: "grokbot", shape: "cloud", gaze: "left", colour: "green" };
    const view = await openChat();

    const expected = { engine: "grokbot", colour: "bav-c--green", shape: "cloud", gaze: "left" };
    await waitFor(() => expect(pictureOf(element(view, ".chat__head .bav"))).toEqual(expected));
    expect(pictureOf(element(view, ".roster__row.is-active .bav"))).toEqual(expected);
    expect(pictureOf(element(view, ".chat__empty-avatar .bav"))).toEqual(expected);
  });

  it("lets the owner change the picture through the Info dialog and keeps it read-only for a member", async () => {
    space.bot.picture = { engine: "grokbot", shape: "blob", gaze: "up", colour: "violet" };
    const view = await openChat();
    await openBotPanel(view);

    expect(pictureOf(element(view, ".bot-settings__photo .bav"))).toEqual({
      engine: "grokbot",
      colour: "bav-c--violet",
      shape: "blob",
      gaze: "up",
    });
    expect(element(view, "[data-bot-picture-status]").textContent).toBe("Violet · Look up");

    const changeButton = element<HTMLButtonElement>(view, "[data-bot-picture]");
    flush(() => fireEvent.click(changeButton));

    const dialog = () => document.querySelector<HTMLElement>(".bpe-dialog");
    await waitFor(() => expect(dialog()).toBeTruthy());

    const swatches = () =>
      Array.from(dialog()?.querySelectorAll<HTMLButtonElement>("[data-colour-swatch]") ?? []);
    const buttonByText = (label: string) =>
      Array.from(dialog()?.querySelectorAll<HTMLButtonElement>("button") ?? []).find(
        (known) => known.textContent?.trim() === label,
      );

    await waitFor(() => expect(swatches()).toHaveLength(11));
    const saveButton = () => buttonByText("Save");
    expect(saveButton()?.disabled).toBe(true);

    const green = swatches().find((known) => known.getAttribute("aria-label") === "Green");
    const cloud = dialog()?.querySelector<HTMLButtonElement>('[data-grokbot-shape-option="cloud"]');
    const left = dialog()?.querySelector<HTMLButtonElement>('[data-grokbot-gaze-option="left"]');
    if (!green || !cloud || !left) {
      throw new Error("the picture dialog has no Green swatch or Grok Bot controls");
    }

    // Picking a colour and shape updates only the preview until Save is
    // clicked, so exploratory edits write a single bot_update event.
    flush(() => fireEvent.click(green));
    expect(green.getAttribute("aria-pressed")).toBe("true");
    expect(space.frames.filter((frame) => frame.name === "bot_update")).toHaveLength(0);
    expect(saveButton()?.disabled).toBe(false);

    flush(() => fireEvent.click(cloud));
    flush(() => fireEvent.click(left));
    expect(space.frames.filter((frame) => frame.name === "bot_update")).toHaveLength(0);

    const confirm = saveButton();
    if (!confirm) throw new Error("no Save button");
    flush(() => fireEvent.click(confirm));
    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "bot_update")).toEqual([
        {
          name: "bot_update",
          args: {
            bot: "b1",
            picture: { engine: "grokbot", shape: "cloud", gaze: "left", colour: "green" },
          },
        },
      ]),
    );
    await waitFor(() => expect(dialog()).toBeNull());
    await waitFor(() =>
      expect(pictureOf(element(view, ".bot-settings__photo .bav"))).toEqual({
        engine: "grokbot",
        colour: "bav-c--green",
        shape: "cloud",
        gaze: "left",
      }),
    );
    await waitFor(() =>
      expect(pictureOf(element(view, ".roster__row.is-active .bav"))).toEqual({
        engine: "grokbot",
        colour: "bav-c--green",
        shape: "cloud",
        gaze: "left",
      }),
    );
    expect(element(view, "[data-bot-picture-status]").textContent).toBe("Green · Look left");
    flush(() => fireEvent.click(element(view, ".page__back")));
    await waitFor(() =>
      expect(pictureOf(element(view, ".chat__head .bav"))).toEqual({
        engine: "grokbot",
        colour: "bav-c--green",
        shape: "cloud",
        gaze: "left",
      }),
    );

    cleanup();
    space.bot.owner = "u2";
    space.bot.access = { kind: "named", users: ["u1"] };
    try {
      const reader = await openChat();
      await openBotPanel(reader);
      const settings = element(reader, ".bot-panel .bot-settings");
      expect(settings.querySelector("[data-bot-picture]")).toBeNull();
      expect(settings.querySelector(".bav")).toBeTruthy();
      expect(element(reader, "[data-bot-picture-status]").textContent).toBe("Green · Look left");
    } finally {
      space.bot.owner = "u1";
      space.bot.access = { kind: "owner_only" };
    }
  });

  it("keeps the picture in the header and the author in a hidden label", async () => {
    space.messages.push({
      id: "m1",
      chat: "h1",
      author: { kind: "bot", id: "b1" },
      acting: "u1",
      text: "The report is ready.",
      at: "2026-01-01T00:00:00.000Z",
      seq: "1",
      run: null,
      file: null,
    });
    const view = await openChat();

    // The conversation repeats no author row and no picture: the header
    // carries the Bot's identity, and the hidden label keeps who wrote each
    // Message available to assistive tech.
    expect(element(view, ".chat__turn--bot > .sr-only").textContent).toBe("Scout");
    expect(view.container.querySelector(".chat__turn--bot .bav")).toBeNull();
    expect(element(view, ".chat__turn--bot .chat__text").textContent).toBe("The report is ready.");
  });

  it("keeps every picture out of the reader's way, while the text names the Bot", async () => {
    const view = await openChat();

    const header = element(view, ".chat__head");
    expect(header.textContent).toContain("Scout");

    for (const picture of view.container.querySelectorAll(".bav")) {
      expect(picture.getAttribute("aria-hidden")).toBe("true");
      expect(picture.hasAttribute("role")).toBe(false);
    }
  });

  it("lets the owner switch an existing Bot from Silhouette Cat to Grok Bot and saves a single update", async () => {
    space.bot.picture = { engine: "cat_ears", cat: "listen", colour: "cyan" };
    const view = await openChat();
    await openBotPanel(view);

    const changeButton = element<HTMLButtonElement>(view, "[data-bot-picture]");
    flush(() => fireEvent.click(changeButton));

    const dialog = () => document.querySelector<HTMLElement>(".bpe-dialog");
    await waitFor(() => expect(dialog()).toBeTruthy());

    const grokbotSeries = dialog()?.querySelector<HTMLButtonElement>(
      '[data-avatar-series="grokbot"]',
    );
    if (!grokbotSeries) throw new Error("missing Grok Bot series option");
    flush(() => fireEvent.click(grokbotSeries));

    // Colour is inherited from the previous picture.
    expect(dialog()?.querySelector(".bpe__preview .bav")?.classList.contains("bav-c--cyan")).toBe(
      true,
    );

    const teardrop = dialog()?.querySelector<HTMLButtonElement>(
      '[data-grokbot-shape-option="teardrop"]',
    );
    const left = dialog()?.querySelector<HTMLButtonElement>('[data-grokbot-gaze-option="left"]');
    if (!teardrop || !left) throw new Error("missing grokbot controls");
    flush(() => fireEvent.click(teardrop));
    flush(() => fireEvent.click(left));

    const save = Array.from(dialog()?.querySelectorAll<HTMLButtonElement>("button") ?? []).find(
      (known) => known.textContent?.trim() === "Save",
    );
    if (!save) throw new Error("missing Save button");
    flush(() => fireEvent.click(save));

    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "bot_update")).toEqual([
        {
          name: "bot_update",
          args: {
            bot: "b1",
            picture: { engine: "grokbot", shape: "teardrop", gaze: "left", colour: "cyan" },
          },
        },
      ]),
    );
    await waitFor(() => expect(dialog()).toBeNull());
    await waitFor(() =>
      expect(element(view, ".roster__row.is-active .bav").getAttribute("data-avatar-engine")).toBe(
        "grokbot",
      ),
    );
    const changed = element(view, ".bot-settings__photo .bav");
    expect(changed.getAttribute("data-avatar-engine")).toBe("grokbot");
    expect(changed.classList.contains("bav-c--cyan")).toBe(true);
    expect(element(view, "[data-bot-picture-status]").textContent).toBe("Cyan · Look left");
  });

  it("lets the owner switch an existing Bot to an illustrated Neha Cat without a coat swatch", async () => {
    space.bot.picture = { engine: "vermilion" };
    const view = await openChat();
    await openBotPanel(view);

    const changeButton = element<HTMLButtonElement>(view, "[data-bot-picture]");
    flush(() => fireEvent.click(changeButton));

    const dialog = () => document.querySelector<HTMLElement>(".bpe-dialog");
    await waitFor(() => expect(dialog()).toBeTruthy());

    const catSeries = dialog()?.querySelector<HTMLButtonElement>(
      '[data-avatar-series="cat_coats"]',
    );
    if (!catSeries) throw new Error("missing cat_coats series option");
    flush(() => fireEvent.click(catSeries));
    const calico = await waitFor(() => {
      const option = dialog()?.querySelector<HTMLButtonElement>('[data-cat-option="calico"]');
      expect(option).toBeTruthy();
      return option as HTMLButtonElement;
    });
    expect(dialog()?.querySelectorAll("[data-colour-swatch]")).toHaveLength(0);
    flush(() => fireEvent.click(calico));

    const save = Array.from(dialog()?.querySelectorAll<HTMLButtonElement>("button") ?? []).find(
      (known) => known.textContent?.trim() === "Save",
    );
    if (!save) throw new Error("missing Save button");
    flush(() => fireEvent.click(save));

    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "bot_update")).toEqual([
        {
          name: "bot_update",
          args: { bot: "b1", picture: { engine: "cat_coats", cat: "calico" } },
        },
      ]),
    );
    await waitFor(() => expect(dialog()).toBeNull());
    await waitFor(() =>
      expect(element(view, ".roster__row.is-active .bav").getAttribute("data-avatar-engine")).toBe(
        "cat_coats",
      ),
    );
    expect(element(view, ".bot-settings__photo .bav").getAttribute("data-avatar-engine")).toBe(
      "cat_coats",
    );
    expect(element(view, "[data-bot-picture-status]").textContent).toBe("Calico");
  });

  it("lets the owner switch an existing Bot to a Pixel Guild companion", async () => {
    space.bot.picture = { engine: "vermilion" };
    const view = await openChat();
    await openBotPanel(view);

    const changeButton = element<HTMLButtonElement>(view, "[data-bot-picture]");
    flush(() => fireEvent.click(changeButton));

    const dialog = () => document.querySelector<HTMLElement>(".bpe-dialog");
    await waitFor(() => expect(dialog()).toBeTruthy());

    const pixelSeries = dialog()?.querySelector<HTMLButtonElement>(
      '[data-avatar-series="pixel_guild"]',
    );
    if (!pixelSeries) throw new Error("missing pixel_guild series option");
    flush(() => fireEvent.click(pixelSeries));

    const owl = await waitFor(() => {
      const option = dialog()?.querySelector<HTMLButtonElement>(
        '[data-pixel-companion-option="owl"]',
      );
      expect(option).toBeTruthy();
      return option as HTMLButtonElement;
    });
    const variantB = dialog()?.querySelector<HTMLButtonElement>('[data-pixel-variant-option="b"]');
    if (!variantB) throw new Error("missing pixel guild controls");
    flush(() => fireEvent.click(owl));
    flush(() => fireEvent.click(variantB));

    const save = Array.from(dialog()?.querySelectorAll<HTMLButtonElement>("button") ?? []).find(
      (known) => known.textContent?.trim() === "Save",
    );
    if (!save) throw new Error("missing Save button");
    flush(() => fireEvent.click(save));

    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "bot_update")).toEqual([
        {
          name: "bot_update",
          args: { bot: "b1", picture: { engine: "pixel_guild", companion: "owl", variant: "b" } },
        },
      ]),
    );
    await waitFor(() => expect(dialog()).toBeNull());
    await waitFor(() =>
      expect(element(view, ".roster__row.is-active .bav").getAttribute("data-avatar-engine")).toBe(
        "pixel_guild",
      ),
    );
    expect(element(view, ".bot-settings__photo .bav").getAttribute("data-avatar-engine")).toBe(
      "pixel_guild",
    );
    expect(element(view, "[data-bot-picture-status]").textContent).toBe("Snowy Owl");
  });

  it("lets the owner switch an existing Bot to a Gummy Dice material", async () => {
    space.bot.picture = { engine: "vermilion" };
    const view = await openChat();
    await openBotPanel(view);

    const changeButton = element<HTMLButtonElement>(view, "[data-bot-picture]");
    flush(() => fireEvent.click(changeButton));

    const dialog = () => document.querySelector<HTMLElement>(".bpe-dialog");
    await waitFor(() => expect(dialog()).toBeTruthy());

    const gummySeries = dialog()?.querySelector<HTMLButtonElement>('[data-avatar-series="gummy"]');
    if (!gummySeries) throw new Error("missing gummy series option");
    flush(() => fireEvent.click(gummySeries));

    const amber = await waitFor(() => {
      const option = dialog()?.querySelector<HTMLButtonElement>(
        '[data-gummy-material-option="amber"]',
      );
      expect(option).toBeTruthy();
      return option as HTMLButtonElement;
    });
    flush(() => fireEvent.click(amber));

    const save = Array.from(dialog()?.querySelectorAll<HTMLButtonElement>("button") ?? []).find(
      (known) => known.textContent?.trim() === "Save",
    );
    if (!save) throw new Error("missing Save button");
    flush(() => fireEvent.click(save));

    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "bot_update")).toEqual([
        {
          name: "bot_update",
          args: { bot: "b1", picture: { engine: "gummy", material: "amber" } },
        },
      ]),
    );
    await waitFor(() => expect(dialog()).toBeNull());
    await waitFor(() =>
      expect(element(view, ".roster__row.is-active .bav").getAttribute("data-avatar-engine")).toBe(
        "gummy",
      ),
    );
    expect(element(view, ".bot-settings__photo .bav").getAttribute("data-avatar-engine")).toBe(
      "gummy",
    );
    expect(element(view, "[data-bot-picture-status]").textContent).toBe("Amber");
  });
});
