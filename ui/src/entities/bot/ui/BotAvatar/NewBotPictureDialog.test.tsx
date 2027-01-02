import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { BotPicture } from "@/shared/api";
import { t } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { NewBotPictureDialog, type NewBotPictureDraft } from "./NewBotPictureDialog";
import { botColour, pictureColour } from "./palette";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  Reflect.deleteProperty(window as unknown as Record<string, unknown>, "matchMedia");
  document.body.replaceChildren();
});

function option<T extends Element = HTMLButtonElement>(selector: string): T {
  const found = document.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector}`);
  return found;
}

function click(target: Element): void {
  flush(() => fireEvent.click(target));
}

function press(selector: string): void {
  click(option(selector));
}

function buttonNamed(name: string): HTMLButtonElement {
  const found = Array.from(document.querySelectorAll<HTMLButtonElement>("button")).find(
    (button) => (button.getAttribute("aria-label") ?? button.textContent?.trim()) === name,
  );
  if (!found) throw new Error(`no ${name} button`);
  return found;
}

function pressed(selector: string): boolean {
  return option(selector).getAttribute("aria-pressed") === "true";
}

const hero = () => option(".nbp__hero .bav");
const gummyMaterial = () =>
  hero().querySelector(".bav__art--gummy")?.getAttribute("data-gummy-material");

interface Opened {
  onCancel: ReturnType<typeof vi.fn>;
  onDone: ReturnType<
    typeof vi.fn<(picture: BotPicture, draft: NewBotPictureDraft, colourChanged: boolean) => void>
  >;
}

function open(
  picture: BotPicture,
  extra: {
    name?: string;
    draft?: NewBotPictureDraft;
    onCancel?: () => void;
    onDone?: (picture: BotPicture, draft: NewBotPictureDraft, colourChanged: boolean) => void;
  } = {},
): Opened {
  const onCancel = vi.fn(extra.onCancel);
  const onDone = vi.fn<
    (picture: BotPicture, draft: NewBotPictureDraft, colourChanged: boolean) => void
  >(extra.onDone);
  render(() => (
    <NewBotPictureDialog
      name={extra.name ?? "Nova"}
      picture={picture}
      draft={extra.draft}
      onCancel={onCancel}
      onDone={onDone}
    />
  ));
  return { onCancel, onDone };
}

const gummy: BotPicture = { engine: "gummy", material: "raspberry" };

const STYLE_LABEL_KEYS = {
  gummy: "bot.picture.engine.gummy",
  vermilion: "bot.picture.engine.vermilion",
  grokbot: "bot.picture.engine.grokbot",
  cat_ears: "bot.picture.engine.catEars",
  cat_coats: "bot.picture.engine.catCoats",
  pixel_guild: "bot.picture.engine.pixelGuild",
} as const;

describe("NewBotPictureDialog", () => {
  it("keeps the preview and the six styles pure images with accessible names", async () => {
    open(gummy);
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());

    const styles = Array.from(document.querySelectorAll<HTMLButtonElement>("[data-avatar-series]"));
    expect(styles.map((style) => style.getAttribute("data-avatar-series"))).toEqual([
      "vermilion",
      "gummy",
      "grokbot",
      "cat_ears",
      "cat_coats",
      "pixel_guild",
    ]);
    for (const style of styles) {
      // Pure image: the only content is the rendered avatar, and its name is spoken.
      expect(style.querySelector(".bav")).toBeTruthy();
      expect(style.textContent?.trim()).toBe("");
      expect(style.getAttribute("aria-label")).toBe(
        t(
          STYLE_LABEL_KEYS[
            style.getAttribute("data-avatar-series") as keyof typeof STYLE_LABEL_KEYS
          ],
        ),
      );
      expect(style.getAttribute("aria-pressed")).toBe(
        style.getAttribute("data-avatar-series") === "gummy" ? "true" : "false",
      );
    }
    expect(hero().getAttribute("data-avatar-engine")).toBe("gummy");

    // Option names are accessible but never painted, and hovering or focusing
    // an option opens no tooltip.
    const materials = Array.from(
      document.querySelectorAll<HTMLButtonElement>("[data-gummy-material-option]"),
    );
    expect(materials).toHaveLength(6);
    for (const material of materials) {
      expect(material.textContent?.trim()).toBe("");
      expect(material.getAttribute("aria-label")).toBeTruthy();
    }
    const sample = materials[1];
    if (!sample) throw new Error("missing sample material");
    sample.focus();
    flush(() => fireEvent.mouseEnter(sample));
    flush(() => fireEvent.focusIn(sample));
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
  });

  it("only applies the current picture and a full six-style draft after Done", async () => {
    const { onDone } = open(gummy);
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());

    press('[data-gummy-material-option="sea_salt"]');
    expect(gummyMaterial()).toBe("sea_salt");

    click(buttonNamed(t("bot.picture.done")));
    expect(onDone).toHaveBeenCalledTimes(1);
    const [picture, draft, colourChanged] = onDone.mock.calls[0] as [
      BotPicture,
      NewBotPictureDraft,
      boolean,
    ];
    expect(picture).toEqual({ engine: "gummy", material: "sea_salt" });
    expect(Object.keys(draft.pictures).sort()).toEqual([
      "cat_coats",
      "cat_ears",
      "grokbot",
      "gummy",
      "pixel_guild",
      "vermilion",
    ]);
    expect(draft.pictures.gummy).toEqual({ engine: "gummy", material: "sea_salt" });
    expect(draft.pickedColours).toEqual([]);
    expect(colourChanged).toBe(false);
  });

  it("creates each illustrated series with its own options and Done payload", async () => {
    const brand = open(gummy);
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
    press('[data-avatar-series="vermilion"]');
    expect(document.querySelectorAll("[data-vermilion-preview]")).toHaveLength(5);
    click(buttonNamed(t("bot.picture.done")));
    expect(brand.onDone.mock.calls[0]?.[0]).toEqual({ engine: "vermilion" });
    cleanup();
    document.body.replaceChildren();

    const grok = open(gummy);
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
    press('[data-avatar-series="grokbot"]');
    await waitFor(() =>
      expect(document.querySelector('[data-grokbot-shape-option="cloud"]')).toBeTruthy(),
    );
    press('[data-grokbot-shape-option="cloud"]');
    press('[data-trait="variant"]');
    press('[data-grokbot-gaze-option="left"]');
    click(buttonNamed(t("bot.picture.done")));
    expect(grok.onDone.mock.calls[0]?.[0]).toMatchObject({
      engine: "grokbot",
      shape: "cloud",
      gaze: "left",
    });
    cleanup();
    document.body.replaceChildren();

    const cats = open(gummy);
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
    press('[data-avatar-series="cat_coats"]');
    await waitFor(() => expect(document.querySelector('[data-cat-option="calico"]')).toBeTruthy());
    press('[data-cat-option="calico"]');
    click(buttonNamed(t("bot.picture.done")));
    expect(cats.onDone.mock.calls[0]?.[0]).toEqual({ engine: "cat_coats", cat: "calico" });
    cleanup();
    document.body.replaceChildren();

    const pixel = open(gummy);
    await waitFor(() => expect(document.querySelector("[data-avatar-series]")).toBeTruthy());
    press('[data-avatar-series="pixel_guild"]');
    await waitFor(() =>
      expect(document.querySelectorAll("[data-pixel-companion-option]")).toHaveLength(16),
    );
    press('[data-pixel-companion-option="dragon"]');
    press('[data-trait="variant"]');
    press('[data-pixel-variant-option="b"]');
    click(buttonNamed(t("bot.picture.done")));
    expect(pixel.onDone.mock.calls[0]?.[0]).toEqual({
      engine: "pixel_guild",
      companion: "dragon",
      variant: "b",
    });
  });

  it("remembers pose, colour, and panel per style while the subpage is open", async () => {
    open(gummy);
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());

    press('[data-avatar-series="cat_ears"]');
    await waitFor(() => expect(document.querySelector('[data-cat-option="wink"]')).toBeTruthy());
    press('[data-cat-option="wink"]');
    press('[data-trait="colour"]');
    press('[data-colour-swatch="blue"]');
    expect(pressed('[data-colour-swatch="blue"]')).toBe(true);

    press('[data-avatar-series="grokbot"]');
    press('[data-trait="colour"]');
    press('[data-colour-swatch="green"]');
    expect(pressed('[data-colour-swatch="green"]')).toBe(true);

    // Back to the cat: its colour panel and hand-picked colour are still there.
    press('[data-avatar-series="cat_ears"]');
    await waitFor(() => expect(hero().getAttribute("data-avatar-engine")).toBe("cat_ears"));
    expect(pressed('[data-trait="colour"]')).toBe(true);
    expect(pressed('[data-colour-swatch="blue"]')).toBe(true);
    press('[data-trait="looks"]');
    expect(pressed('[data-cat-option="wink"]')).toBe(true);

    // Grok Bot kept its own colour too.
    press('[data-avatar-series="grokbot"]');
    expect(pressed('[data-colour-swatch="green"]')).toBe(true);
  });

  it("undoes picture changes across styles but skips panel changes, including Cmd/Ctrl+Z", async () => {
    open(gummy);
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());
    expect(option("[data-picture-undo]").hasAttribute("disabled")).toBe(true);

    press('[data-gummy-material-option="amber"]');
    expect(gummyMaterial()).toBe("amber");
    expect(option("[data-picture-undo]").hasAttribute("disabled")).toBe(false);
    press('[data-avatar-series="cat_ears"]');
    await waitFor(() => expect(document.querySelector('button[data-trait="colour"]')).toBeTruthy());
    press('button[data-trait="colour"]');
    press("[data-picture-undo]");
    expect(pressed('[data-avatar-series="gummy"]')).toBe(true);
    expect(gummyMaterial()).toBe("amber");
    press("[data-picture-undo]");
    expect(gummyMaterial()).toBe("raspberry");

    vi.spyOn(Math, "random").mockReturnValue(0.999);
    press("[data-picture-random]");
    expect(gummyMaterial()).not.toBe("raspberry");
    flush(() => fireEvent.keyDown(document, { key: "z", ctrlKey: true }));
    expect(gummyMaterial()).toBe("raspberry");
    expect(option("[data-picture-undo]").hasAttribute("disabled")).toBe(true);
  });

  it("announces consecutive shuffles even when the colour and message stay the same", async () => {
    open({ engine: "grokbot", shape: "blob", gaze: "up", colour: "violet" });
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());
    const status = option<HTMLElement>('.new-bot-picture [role="status"]');
    expect(status.textContent).toBe("Violet · Look up");
    press("[data-picture-random]");
    expect(status.textContent).toBe("Violet · Look updated");
    const first = status.firstChild;
    press("[data-picture-random]");
    expect(status.textContent).toBe("Violet · Look updated");
    expect(status.firstChild).not.toBe(first);
    press('[data-trait="colour"]');
    press('[data-colour-swatch="green"]');
    expect(status.textContent).toContain("Green");
  });

  it("keeps each style's hand-picked colour across Done and reopening while unpicked colours follow the name", async () => {
    const first = open(gummy);
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());

    press('[data-avatar-series="cat_ears"]');
    await waitFor(() => expect(document.querySelector('[data-trait="colour"]')).toBeTruthy());
    press('[data-trait="colour"]');
    press('[data-colour-swatch="blue"]');
    // Switch to Grok Bot without picking its colour, then finish on Grok Bot.
    press('[data-avatar-series="grokbot"]');
    click(buttonNamed(t("bot.picture.done")));
    expect(first.onDone).toHaveBeenCalledTimes(1);
    const [returned, draft, colourChanged] = first.onDone.mock.calls[0] as [
      BotPicture,
      NewBotPictureDraft,
      boolean,
    ];
    if (returned.engine !== "grokbot") throw new Error("expected the grokbot picture");
    expect(colourChanged).toBe(false);
    expect(draft.pickedColours).toEqual(["cat_ears"]);
    expect(pictureColour(draft.pictures.cat_ears ?? null)).toBe("blue");

    cleanup();
    const staleGrokColour = pictureColour(returned);
    if (staleGrokColour === null) throw new Error("the grokbot picture carries no colour");
    const renamed =
      ["Nova", "Kite", "Aura", "Milo", "Rune"].find(
        (name) => botColour(name) !== "blue" && botColour(name) !== staleGrokColour,
      ) ?? "Nova";
    // The form re-derives the unpicked colour from the new name before it
    // reopens the subpage; Grok Bot carries that colour in.
    const reopened: BotPicture = { ...returned, colour: botColour(renamed) };
    const second = open(reopened, { name: renamed, draft });
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());

    // The cat keeps its hand-picked blue despite the new name.
    press('[data-avatar-series="cat_ears"]');
    await waitFor(() => expect(document.querySelector('[data-trait="colour"]')).toBeTruthy());
    press('[data-trait="colour"]');
    expect(pressed('[data-colour-swatch="blue"]')).toBe(true);
    expect(pressed(`[data-colour-swatch="${botColour(renamed)}"]`)).toBe(false);

    // Grok Bot was never hand-picked, so it takes the new name's colour.
    press('[data-avatar-series="grokbot"]');
    press('[data-trait="colour"]');
    expect(pressed(`[data-colour-swatch="${botColour(renamed)}"]`)).toBe(true);
    expect(pressed(`[data-colour-swatch="${staleGrokColour}"]`)).toBe(false);

    // Finishing on the cat reports that its colour was hand-picked.
    press('[data-avatar-series="cat_ears"]');
    click(buttonNamed(t("bot.picture.done")));
    const [, , catColourChanged] = second.onDone.mock.calls[0] as [
      BotPicture,
      NewBotPictureDraft,
      boolean,
    ];
    expect(catColourChanged).toBe(true);
  });

  it("restores the remembered panel and pose from a draft", async () => {
    const draft: NewBotPictureDraft = {
      pictures: {
        cat_ears: { engine: "cat_ears", cat: "wink", colour: "blue" },
        grokbot: { engine: "grokbot", shape: "cloud", gaze: "left", colour: "green" },
      },
      panels: { cat_ears: "colour" },
      pickedColours: ["cat_ears"],
    };
    open(gummy, { draft });
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());

    press('[data-avatar-series="cat_ears"]');
    await waitFor(() => expect(hero().getAttribute("data-avatar-engine")).toBe("cat_ears"));
    expect(pressed('[data-trait="colour"]')).toBe(true);
    expect(pressed('[data-colour-swatch="blue"]')).toBe(true);
    press('[data-trait="looks"]');
    expect(pressed('[data-cat-option="wink"]')).toBe(true);
  });

  it("cancels without applying anything, even after an undo", async () => {
    const { onCancel, onDone } = open(gummy);
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());

    press('[data-gummy-material-option="amber"]');
    press("[data-picture-undo]");
    expect(pressed('[data-gummy-material-option="raspberry"]')).toBe(true);

    click(buttonNamed(t("common.cancel")));
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onDone).not.toHaveBeenCalled();
    click(buttonNamed(t("bot.picture.close")));
    expect(onCancel).toHaveBeenCalledTimes(2);
    expect(onDone).not.toHaveBeenCalled();
  });

  it("uses real avatar thumbnails for gaze and outfit without showing their names", async () => {
    const { onDone } = open({
      engine: "grokbot",
      shape: "blob",
      gaze: "up",
      colour: "blue",
    });
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());

    press('[data-trait="variant"]');
    const gazes = Array.from(
      document.querySelectorAll<HTMLButtonElement>("[data-grokbot-gaze-option]"),
    );
    expect(gazes.map((gaze) => gaze.getAttribute("data-grokbot-gaze-option"))).toEqual([
      "up",
      "left",
    ]);
    for (const gaze of gazes) {
      expect(gaze.querySelector(".bav")).toBeTruthy();
      expect(gaze.textContent?.trim()).toBe("");
      expect(gaze.getAttribute("aria-label")).toBeTruthy();
    }
    press('[data-grokbot-gaze-option="left"]');
    await waitFor(() =>
      expect(hero().querySelector("svg")?.getAttribute("data-grokbot-gaze")).toBe("left"),
    );

    click(buttonNamed(t("bot.picture.done")));
    expect(onDone.mock.calls[0]?.[0]).toEqual({
      engine: "grokbot",
      shape: "blob",
      gaze: "left",
      colour: "blue",
    });

    cleanup();
    open({ engine: "pixel_guild", companion: "dragon", variant: "a" });
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());
    press('[data-trait="variant"]');
    const outfits = Array.from(
      document.querySelectorAll<HTMLButtonElement>("[data-pixel-variant-option]"),
    );
    expect(outfits.map((outfit) => outfit.getAttribute("data-pixel-variant-option"))).toEqual([
      "a",
      "b",
    ]);
    for (const outfit of outfits) {
      expect(outfit.querySelector(".bav")).toBeTruthy();
      expect(outfit.textContent?.trim()).toBe("");
      expect(outfit.getAttribute("aria-label")).toBeTruthy();
    }
    press('[data-pixel-variant-option="b"]');
    expect(pressed('[data-pixel-variant-option="b"]')).toBe(true);
  });

  it("previews cat motion beside the large image and stops without saving a pose", async () => {
    const picture: BotPicture = { engine: "cat_coats", cat: "calico" };
    const { onCancel, onDone } = open(picture);
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());
    await waitFor(() =>
      expect(hero().querySelector("svg")?.getAttribute("data-cat-id")).toBe("calico"),
    );

    const motion = option("[data-picture-motion]");
    click(motion);
    expect(motion.getAttribute("aria-pressed")).toBe("true");
    expect(hero().classList.contains("bav--thinking")).toBe(true);

    // The phone Back and desktop Escape both close the top dialog shortcut
    // layer: the first press peels off the running motion preview.
    flush(() => closeShortcutLayer());
    expect(motion.getAttribute("aria-pressed")).toBe("false");
    expect(hero().classList.contains("bav--idle")).toBe(true);
    expect(document.querySelector(".new-bot-picture")).toBeTruthy();
    expect(onDone).not.toHaveBeenCalled();

    // The next press closes the subpage back to the form through Cancel.
    flush(() => closeShortcutLayer());
    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(onDone).not.toHaveBeenCalled();
  });

  it("renders only Done and the corner close on a phone, with Cancel on a wide window", async () => {
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) =>
        ({
          matches: true,
          media: query,
          onchange: null,
          addEventListener: vi.fn(),
          removeEventListener: vi.fn(),
          addListener: vi.fn(),
          removeListener: vi.fn(),
          dispatchEvent: () => false,
        }) as unknown as MediaQueryList,
    });
    open(gummy);
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());
    expect(buttonNamed(t("bot.picture.done"))).toBeTruthy();
    expect(buttonNamed(t("bot.picture.close"))).toBeTruthy();
    expect(() => buttonNamed(t("common.cancel"))).toThrow();

    cleanup();
    Reflect.deleteProperty(window as unknown as Record<string, unknown>, "matchMedia");
    open(gummy);
    await waitFor(() => expect(document.querySelector(".new-bot-picture")).toBeTruthy());
    expect(buttonNamed(t("common.cancel"))).toBeTruthy();
  });
});
