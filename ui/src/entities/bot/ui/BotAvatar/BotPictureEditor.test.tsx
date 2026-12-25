import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { BotPicture } from "@/shared/api";
import {
  type AnyAvatarEngine,
  AVATAR_ENGINES,
  type BotColour,
  BotPictureDialog,
  BotPictureEditor,
  ColourPicker,
  diceEngine,
  eraseAvatarEngine,
  isBotColour,
  loadPreferredEngine,
  pictureColour,
  savePreferredEngine,
} from "./index";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  localStorage.clear();
});

type SecondPicture = { engine: "mock_bot"; colour: BotColour; variant: string };

function makeSecondEngine(): AnyAvatarEngine {
  return {
    id: "mock_bot" as BotPicture["engine"],
    labelKey: "bot.picture.title",
    isValid(picture): picture is BotPicture {
      if (picture == null || typeof picture !== "object") return false;
      const candidate = picture as Record<string, unknown>;
      return (
        candidate.engine === "mock_bot" &&
        isBotColour(candidate.colour) &&
        typeof candidate.variant === "string"
      );
    },
    derive: () =>
      ({ engine: "mock_bot", colour: "violet", variant: "star" }) as unknown as BotPicture,
    random: (hint) =>
      ({
        engine: "mock_bot",
        colour: hint?.colour ?? "violet",
        variant: "star",
      }) as unknown as BotPicture,
    adaptFrom(previous) {
      return {
        engine: "mock_bot",
        colour: pictureColour(previous) ?? "violet",
        variant: "star",
      } as unknown as BotPicture;
    },
    describe(picture) {
      const cast = picture as unknown as SecondPicture;
      return `Mock ${cast.variant} ${cast.colour}`;
    },
    Render(props) {
      const cast = () => props.picture as unknown as SecondPicture;
      return <div class="bav__art bav__art--mock" data-mock-variant={cast().variant} />;
    },
    Controls(props) {
      const cast = () => props.picture as unknown as SecondPicture;
      return (
        <div class="bpe__controls">
          <button
            type="button"
            disabled={props.disabled}
            onClick={() =>
              props.onChange({
                ...cast(),
                variant: cast().variant === "star" ? "heart" : "star",
              } as unknown as BotPicture)
            }
          >
            Next variant
          </button>
          <ColourPicker
            colour={cast().colour}
            disabled={props.disabled}
            onPick={(colour) =>
              props.onChange({ ...cast(), colour } as unknown as BotPicture, {
                colourChanged: true,
              })
            }
          />
        </div>
      );
    },
  };
}

describe("BotPictureEditor", () => {
  it("hides the series switcher when only one engine is registered", () => {
    const onChange = vi.fn();
    const view = render(() => (
      <BotPictureEditor
        name="Scout"
        picture={{ engine: "dice", colour: "violet", value: 12 }}
        engines={[eraseAvatarEngine(diceEngine)]}
        onChange={onChange}
      />
    ));
    expect(view.container.querySelector(".bpe__series")).toBeNull();
    expect(view.container.querySelectorAll("[data-colour-swatch]")).toHaveLength(11);
  });

  it("shows all built-in series by default and switches between them with colour adaptation", () => {
    const [picture, setPicture] = createSignal<BotPicture>({
      engine: "grokbot",
      shape: "blob",
      gaze: "up",
      colour: "orange",
    });
    const view = render(() => (
      <BotPictureEditor
        name="Scout"
        picture={picture()}
        engines={AVATAR_ENGINES}
        showPreview
        onChange={(next) => setPicture(next)}
      />
    ));
    const series = view.container.querySelectorAll<HTMLButtonElement>("[data-avatar-series]");
    expect(Array.from(series).map((b) => b.getAttribute("data-avatar-series"))).toEqual([
      "gummy",
      "vermilion",
      "grokbot",
      "cat_ears",
      "cat_coats",
      "pixel_guild",
    ]);

    // Switch to Gummy Dice: adapts orange to amber, shows 6 named material tiles with check mark, and shuffles cleanly.
    const gummySeries = series[0];
    if (!gummySeries) throw new Error("missing gummy series button");
    flush(() => fireEvent.click(gummySeries));
    expect(picture()).toEqual({ engine: "gummy", material: "amber" });
    expect(view.container.querySelectorAll("[data-colour-swatch]")).toHaveLength(0);
    expect(view.container.querySelectorAll("[data-gummy-material-option]")).toHaveLength(6);
    const amberTile = view.container.querySelector<HTMLButtonElement>(
      '[data-gummy-material-option="amber"]',
    );
    expect(amberTile?.getAttribute("aria-pressed")).toBe("true");
    expect(amberTile?.querySelector(".bpe__gummy-check")).toBeTruthy();

    const seaSaltTile = view.container.querySelector<HTMLButtonElement>(
      '[data-gummy-material-option="sea_salt"]',
    );
    if (!seaSaltTile) throw new Error("missing sea_salt option");
    flush(() => fireEvent.click(seaSaltTile));
    expect(picture()).toEqual({ engine: "gummy", material: "sea_salt" });
    expect(seaSaltTile.querySelector(".bpe__gummy-check")).toBeTruthy();

    const gummyShuffle = view.container.querySelector<HTMLButtonElement>(".bpe__shuffle-button");
    if (!gummyShuffle) throw new Error("missing gummy shuffle button");
    flush(() => fireEvent.click(gummyShuffle));
    expect(picture()).not.toEqual({ engine: "gummy", material: "sea_salt" });

    // Switch to Neha Die (vermilion): replaces legacy dice, shows 5 cue preview buttons, no colour swatches.
    const vermilionSeries = series[1];
    if (!vermilionSeries) throw new Error("missing vermilion series button");
    flush(() => fireEvent.click(vermilionSeries));
    expect(picture()).toEqual({ engine: "vermilion" });
    expect(view.container.querySelectorAll("[data-colour-swatch]")).toHaveLength(0);
    expect(view.container.querySelectorAll("[data-vermilion-preview]")).toHaveLength(5);

    const grokbotSeries = series[2];
    if (!grokbotSeries) throw new Error("missing grokbot series button");
    flush(() => fireEvent.click(grokbotSeries));
    const afterGrok = picture();
    expect(afterGrok.engine).toBe("grokbot");
    expect("colour" in afterGrok ? afterGrok.colour : null).toBe("orange");
    expect(view.container.querySelectorAll("[data-grokbot-shape-option]")).toHaveLength(8);
    expect(view.container.querySelectorAll("[data-grokbot-gaze-option]")).toHaveLength(2);

    const cloud = view.container.querySelector<HTMLButtonElement>(
      '[data-grokbot-shape-option="cloud"]',
    );
    const left = view.container.querySelector<HTMLButtonElement>(
      '[data-grokbot-gaze-option="left"]',
    );
    if (!cloud || !left) throw new Error("missing grokbot shape or gaze option");
    flush(() => fireEvent.click(cloud));
    flush(() => fireEvent.click(left));
    expect(picture()).toEqual({
      engine: "grokbot",
      shape: "cloud",
      gaze: "left",
      colour: "orange",
    });

    const shuffle = view.container.querySelector<HTMLButtonElement>(".bpe__shuffle-button");
    const status = view.container.querySelector('[role="status"]');
    if (!shuffle || !status) throw new Error("missing shuffle button or status");
    flush(() => fireEvent.click(shuffle));
    const afterFirstShuffle = picture();
    expect(afterFirstShuffle.engine).toBe("grokbot");
    expect(afterFirstShuffle).not.toEqual({
      engine: "grokbot",
      shape: "cloud",
      gaze: "left",
      colour: "orange",
    });
    expect(status.textContent).toBe("Orange · Look updated");
    const firstNode = status.firstChild;

    flush(() => fireEvent.click(shuffle));
    expect(status.textContent).toBe("Orange · Look updated");
    expect(status.firstChild).not.toBe(firstNode);

    // Switch to Series A (cat_ears): inherits orange, shows 8 cats, motion preview, and 11 swatches.
    const catEarsSeries = series[3];
    const catCoatsSeries = series[4];
    if (!catEarsSeries || !catCoatsSeries) throw new Error("missing cat series buttons");
    flush(() => fireEvent.click(catEarsSeries));
    const afterEars = picture();
    expect(afterEars.engine).toBe("cat_ears");
    expect(afterEars.engine === "cat_ears" ? afterEars.colour : null).toBe("orange");
    expect(view.container.querySelectorAll("[data-cat-option]")).toHaveLength(8);
    expect(view.container.querySelectorAll("[data-colour-swatch]")).toHaveLength(11);
    const winkOption = view.container.querySelector<HTMLButtonElement>('[data-cat-option="wink"]');
    const waitingState = view.container.querySelector<HTMLButtonElement>(
      '[data-cat-state-option="waiting"]',
    );
    if (!winkOption || !waitingState) throw new Error("missing cat controls");
    flush(() => fireEvent.click(winkOption));
    flush(() => fireEvent.click(waitingState));
    expect(picture()).toEqual({ engine: "cat_ears", cat: "wink", colour: "orange" });
    expect(
      view.container.querySelector(".bpe__preview .bav")?.classList.contains("bav--waiting"),
    ).toBe(true);

    // Switch to Series B (cat_coats): resets preview state to idle, omits coat swatches.
    flush(() => fireEvent.click(catCoatsSeries));
    expect(picture().engine).toBe("cat_coats");
    expect(view.container.querySelectorAll("[data-colour-swatch]")).toHaveLength(0);
    expect(
      view.container.querySelector(".bpe__preview .bav")?.classList.contains("bav--idle"),
    ).toBe(true);
    const calicoOption = view.container.querySelector<HTMLButtonElement>(
      '[data-cat-option="calico"]',
    );
    if (!calicoOption) throw new Error("missing calico option");
    flush(() => fireEvent.click(calicoOption));
    expect(picture()).toEqual({ engine: "cat_coats", cat: "calico" });

    // Switch to Pixel Guild: 16 companions, 2 named variant toggles, shuffle, no coat swatches.
    const pixelSeries = series[5];
    if (!pixelSeries) throw new Error("missing pixel_guild series button");
    flush(() => fireEvent.click(pixelSeries));
    expect(picture().engine).toBe("pixel_guild");
    expect(view.container.querySelectorAll("[data-colour-swatch]")).toHaveLength(0);
    expect(view.container.querySelectorAll("[data-pixel-companion-option]")).toHaveLength(16);
    const dragonOption = view.container.querySelector<HTMLButtonElement>(
      '[data-pixel-companion-option="dragon"]',
    );
    const variantB = view.container.querySelector<HTMLButtonElement>(
      '[data-pixel-variant-option="b"]',
    );
    if (!dragonOption || !variantB) throw new Error("missing pixel guild controls");
    flush(() => fireEvent.click(dragonOption));
    expect(variantB.textContent?.trim()).toBe("Frost Dragon");
    flush(() => fireEvent.click(variantB));
    expect(picture()).toEqual({ engine: "pixel_guild", companion: "dragon", variant: "b" });
    expect(status.textContent).toBe("Frost Dragon");

    const pixelShuffle = view.container.querySelector<HTMLButtonElement>(".bpe__shuffle-button");
    if (!pixelShuffle) throw new Error("missing pixel shuffle button");
    flush(() => fireEvent.click(pixelShuffle));
    expect(picture()).not.toEqual({ engine: "pixel_guild", companion: "dragon", variant: "b" });
  });

  it("switches series cleanly, inherits colour, preserves drafts, and never persists before commit", () => {
    const engines: readonly AnyAvatarEngine[] = [eraseAvatarEngine(diceEngine), makeSecondEngine()];
    const [picture, setPicture] = createSignal<BotPicture>({
      engine: "dice",
      colour: "cyan",
      value: 17,
    });

    const view = render(() => (
      <BotPictureEditor
        name="Scout"
        picture={picture()}
        engines={engines}
        showPreview
        onChange={(next) => setPicture(next)}
      />
    ));

    const seriesButtons =
      view.container.querySelectorAll<HTMLButtonElement>("[data-avatar-series]");
    expect(seriesButtons).toHaveLength(2);
    expect(seriesButtons[0]?.getAttribute("aria-pressed")).toBe("true");
    expect(seriesButtons[1]?.getAttribute("aria-pressed")).toBe("false");

    // Switching from Dice(cyan, 17) to the second engine inherits cyan and does
    // not mutate the persisted preferred engine before Save/Create.
    flush(() => fireEvent.click(seriesButtons[1]!));
    expect(picture()).toEqual({ engine: "mock_bot", colour: "cyan", variant: "star" });
    expect(loadPreferredEngine(engines)).toBe("dice");
    expect(
      view.container.querySelector(".bpe__preview .bav")?.getAttribute("data-avatar-engine"),
    ).toBe("mock_bot");

    // Customizing the second engine (variant + colour) and switching back to
    // Dice restores the saved roll (17) while carrying over the new colour.
    const nextVariant = Array.from(view.container.querySelectorAll("button")).find(
      (button) => button.textContent?.trim() === "Next variant",
    );
    const red = view.container.querySelector<HTMLButtonElement>(
      '[data-colour-swatch][aria-label="Red"]',
    );
    if (!nextVariant || !red) throw new Error("missing second engine controls");
    flush(() => fireEvent.click(nextVariant));
    flush(() => fireEvent.click(red));
    expect(picture()).toEqual({ engine: "mock_bot", colour: "red", variant: "heart" });

    flush(() => fireEvent.click(seriesButtons[0]!));
    expect(picture()).toEqual({ engine: "dice", colour: "red", value: 17 });

    // Switching back to the second engine restores its chosen variant ("heart").
    flush(() => fireEvent.click(seriesButtons[1]!));
    expect(picture()).toEqual({ engine: "mock_bot", colour: "red", variant: "heart" });
  });

  it("keeps unvisited series thumbnails stable and matches what clicking them selects", () => {
    const engines: readonly AnyAvatarEngine[] = [eraseAvatarEngine(diceEngine), makeSecondEngine()];
    const rolls = [0.2, 0.85];
    let index = 0;
    vi.spyOn(Math, "random").mockImplementation(() => rolls[index++] ?? 0.5);

    const [picture, setPicture] = createSignal<BotPicture>({
      engine: "mock_bot",
      colour: "blue",
      variant: "star",
    } as unknown as BotPicture);

    const view = render(() => (
      <BotPictureEditor
        name="Scout"
        picture={picture()}
        engines={engines}
        showPreview
        onChange={(next) => setPicture(next)}
      />
    ));

    const diceThumbValue = () =>
      view.container
        .querySelector('[data-avatar-series="dice"] svg[data-die-value]')
        ?.getAttribute("data-die-value");
    const firstShown = diceThumbValue();
    expect(firstShown).toBe("5");

    // Changing colour on the active series updates the unvisited dice thumbnail
    // colour without re-rolling its number.
    const green = view.container.querySelector<HTMLButtonElement>(
      '[data-colour-swatch][aria-label="Green"]',
    );
    if (!green) throw new Error("missing green swatch");
    flush(() => fireEvent.click(green));
    expect(diceThumbValue()).toBe("5");

    // Clicking the dice series selects the exact value shown on its thumbnail.
    const diceSeries = view.container.querySelector<HTMLButtonElement>(
      '[data-avatar-series="dice"]',
    );
    if (!diceSeries) throw new Error("missing dice series button");
    flush(() => fireEvent.click(diceSeries));
    expect(picture()).toEqual({ engine: "dice", colour: "green", value: 5 });
  });

  it("keeps the dialog open with an error when saving returns false or rejects", async () => {
    const onClose = vi.fn();
    const onSave = vi.fn().mockRejectedValueOnce(new Error("network down"));
    render(() => (
      <BotPictureDialog
        name="Scout"
        initial={{ engine: "dice", colour: "violet", value: 5 }}
        onClose={onClose}
        onSave={onSave}
      />
    ));

    const dialog = () => document.querySelector<HTMLElement>(".bpe-dialog");
    const green = dialog()?.querySelector<HTMLButtonElement>(
      '[data-colour-swatch][aria-label="Green"]',
    );
    const buttonByText = (label: string) =>
      Array.from(dialog()?.querySelectorAll<HTMLButtonElement>("button") ?? []).find(
        (button) => button.textContent?.trim() === label,
      );
    expect(buttonByText("Save")?.disabled).toBe(true);
    if (!green) throw new Error("missing green swatch");
    flush(() => fireEvent.click(green));
    expect(buttonByText("Save")?.disabled).toBe(false);

    flush(() => fireEvent.click(buttonByText("Save")!));
    await waitFor(() =>
      expect(dialog()?.querySelector('[role="alert"]')?.textContent).toContain(
        "could not be changed",
      ),
    );
    expect(onSave).toHaveBeenCalledTimes(1);
    expect(onSave).toHaveBeenCalledWith({ engine: "dice", colour: "green", value: 5 });
    expect(onClose).not.toHaveBeenCalled();
    // Dialog must unlock cleanly after rejection so the User can retry or cancel.
    expect(buttonByText("Cancel")?.disabled).toBe(false);
    expect(buttonByText("Save")?.disabled).toBe(false);
  });

  it("re-announces consecutive rolls and clears stale roll status on external picture changes", () => {
    const [picture, setPicture] = createSignal<BotPicture>({
      engine: "dice",
      colour: "violet",
      value: 4,
    });
    const rolls = [0.2, 0.7];
    let index = 0;
    vi.spyOn(Math, "random").mockImplementation(() => rolls[index++] ?? 0.5);

    const view = render(() => (
      <BotPictureEditor
        name="Scout"
        picture={picture()}
        showPreview
        onChange={(next) => setPicture(next)}
      />
    ));

    const status = view.container.querySelector('[role="status"]');
    const rollButton = Array.from(view.container.querySelectorAll("button")).find(
      (button) => button.textContent?.trim() === "Roll again",
    );
    if (!status || !rollButton) throw new Error("missing status or Roll again button");

    expect(status.textContent).toBe("Violet");

    flush(() => fireEvent.click(rollButton));
    expect(status.textContent).toBe("Violet · Pose updated");
    const firstTextNode = status.firstChild;

    // A second consecutive roll replaces the live-region child node so screen
    // readers re-announce even when the localized text is identical.
    flush(() => fireEvent.click(rollButton));
    expect(status.textContent).toBe("Violet · Pose updated");
    expect(status.firstChild).not.toBe(firstTextNode);

    // An external colour change (e.g. typing a Bot name in New Bot) clears the
    // stale roll announcement immediately, and subsequent colour updates keep
    // flowing into the live region.
    const current = picture();
    const rolledValue = current.engine === "dice" ? current.value : 4;
    flush(() => setPicture({ engine: "dice", colour: "green", value: rolledValue }));
    expect(status.textContent).toBe("Green");
    flush(() => setPicture({ engine: "dice", colour: "red", value: rolledValue }));
    expect(status.textContent).toBe("Red");
  });

  it("never persists or loads vermilion as the preferred default engine for new custom Bots", () => {
    localStorage.removeItem("neha.avatarEngine");
    savePreferredEngine("grokbot");
    expect(loadPreferredEngine()).toBe("grokbot");

    savePreferredEngine("vermilion");
    expect(localStorage.getItem("neha.avatarEngine")).toBe("grokbot");
    expect(loadPreferredEngine()).toBe("grokbot");

    // Even if an older session stored vermilion, new custom Bots fall back to the default engine.
    localStorage.setItem("neha.avatarEngine", "vermilion");
    expect(loadPreferredEngine()).toBe("gummy");
  });
});
