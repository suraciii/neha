import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { BotPicture } from "@/shared/api";
import { BotPictureDialog, BotPictureEditor } from "./BotPictureEditor";
import {
  type AnyAvatarEngine,
  AVATAR_ENGINES,
  type BotColour,
  ColourPicker,
  eraseAvatarEngine,
  grokbotEngine,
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
  it("hides the series switcher when only one engine is registered", async () => {
    const onChange = vi.fn();
    const view = render(() => (
      <BotPictureEditor
        name="Scout"
        picture={{ engine: "grokbot", shape: "blob", gaze: "up", colour: "violet" }}
        engines={[eraseAvatarEngine(grokbotEngine)]}
        onChange={onChange}
      />
    ));
    expect(view.container.querySelector(".bpe__series")).toBeNull();
    await waitFor(() =>
      expect(view.container.querySelectorAll("[data-colour-swatch]")).toHaveLength(11),
    );
  });

  it("shows all built-in series by default and switches between them with colour adaptation", async () => {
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
      "vermilion",
      "gummy",
      "grokbot",
      "cat_ears",
      "cat_coats",
      "pixel_guild",
    ]);

    // Switch to Gummy Dice: adapts orange to amber, shows 6 named material tiles with check mark, and shuffles cleanly.
    const gummySeries = series[1];
    if (!gummySeries) throw new Error("missing gummy series button");
    flush(() => fireEvent.click(gummySeries));
    await waitFor(() => expect(picture()).toEqual({ engine: "gummy", material: "amber" }));
    await waitFor(() =>
      expect(view.container.querySelectorAll("[data-gummy-material-option]")).toHaveLength(6),
    );
    expect(view.container.querySelectorAll("[data-colour-swatch]")).toHaveLength(0);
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

    // Switch to Neha Die (vermilion): shows 5 cue preview buttons, no colour swatches.
    const vermilionSeries = series[0];
    if (!vermilionSeries) throw new Error("missing vermilion series button");
    flush(() => fireEvent.click(vermilionSeries));
    await waitFor(() => expect(picture()).toEqual({ engine: "vermilion" }));
    await waitFor(() =>
      expect(view.container.querySelectorAll("[data-vermilion-preview]")).toHaveLength(5),
    );
    expect(view.container.querySelectorAll("[data-colour-swatch]")).toHaveLength(0);

    const grokbotSeries = series[2];
    if (!grokbotSeries) throw new Error("missing grokbot series button");
    flush(() => fireEvent.click(grokbotSeries));
    await waitFor(() => expect(picture().engine).toBe("grokbot"));
    const afterGrok = picture();
    expect("colour" in afterGrok ? afterGrok.colour : null).toBe("orange");
    await waitFor(() =>
      expect(view.container.querySelectorAll("[data-grokbot-shape-option]")).toHaveLength(8),
    );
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
    await waitFor(() => expect(picture().engine).toBe("cat_ears"));
    const afterEars = picture();
    expect(afterEars.engine === "cat_ears" ? afterEars.colour : null).toBe("orange");
    await waitFor(() =>
      expect(view.container.querySelectorAll("[data-cat-option]")).toHaveLength(8),
    );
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
    await waitFor(() => expect(picture().engine).toBe("cat_coats"));
    await waitFor(() =>
      expect(view.container.querySelector('[data-cat-option="calico"]')).toBeTruthy(),
    );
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
    await waitFor(() => expect(picture().engine).toBe("pixel_guild"));
    await waitFor(() =>
      expect(view.container.querySelectorAll("[data-pixel-companion-option]")).toHaveLength(16),
    );
    expect(view.container.querySelectorAll("[data-colour-swatch]")).toHaveLength(0);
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

  it("switches series cleanly, inherits colour, preserves drafts, and never persists before commit", async () => {
    const engines: readonly AnyAvatarEngine[] = [
      eraseAvatarEngine(grokbotEngine),
      makeSecondEngine(),
    ];
    const [picture, setPicture] = createSignal<BotPicture>({
      engine: "grokbot",
      shape: "cloud",
      gaze: "left",
      colour: "cyan",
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

    // Switching from Grokbot(cyan, cloud, left) to the second engine inherits cyan and does
    // not mutate the persisted preferred engine before Save/Create.
    flush(() => fireEvent.click(seriesButtons[1]!));
    expect(picture()).toEqual({ engine: "mock_bot", colour: "cyan", variant: "star" });
    expect(loadPreferredEngine(engines)).toBe("grokbot");
    expect(
      view.container.querySelector(".bpe__preview .bav")?.getAttribute("data-avatar-engine"),
    ).toBe("mock_bot");

    // Customizing the second engine (variant + colour) and switching back to
    // Grokbot restores the saved shape/gaze while carrying over the new colour.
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
    await waitFor(() =>
      expect(picture()).toEqual({
        engine: "grokbot",
        shape: "cloud",
        gaze: "left",
        colour: "red",
      }),
    );

    // Switching back to the second engine restores its chosen variant ("heart").
    flush(() => fireEvent.click(seriesButtons[1]!));
    await waitFor(() =>
      expect(picture()).toEqual({ engine: "mock_bot", colour: "red", variant: "heart" }),
    );
  });

  it("keeps unvisited series thumbnails stable and matches what clicking them selects", async () => {
    const engines: readonly AnyAvatarEngine[] = [
      eraseAvatarEngine(grokbotEngine),
      makeSecondEngine(),
    ];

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

    const grokbotThumbShape = () =>
      view.container
        .querySelector('[data-avatar-series="grokbot"] svg[data-grokbot-shape]')
        ?.getAttribute("data-grokbot-shape");
    await waitFor(() => expect(grokbotThumbShape()).toBeTruthy());
    const firstShown = grokbotThumbShape();

    // Changing colour on the active series updates the unvisited grokbot thumbnail
    // colour without changing its shape.
    const green = view.container.querySelector<HTMLButtonElement>(
      '[data-colour-swatch][aria-label="Green"]',
    );
    if (!green) throw new Error("missing green swatch");
    flush(() => fireEvent.click(green));
    expect(grokbotThumbShape()).toBe(firstShown);

    // Clicking the grokbot series selects the exact shape shown on its thumbnail.
    const grokbotSeries = view.container.querySelector<HTMLButtonElement>(
      '[data-avatar-series="grokbot"]',
    );
    if (!grokbotSeries) throw new Error("missing grokbot series button");
    flush(() => fireEvent.click(grokbotSeries));
    const chosen = picture();
    expect(chosen.engine).toBe("grokbot");
    if (chosen.engine === "grokbot") {
      expect(chosen.colour).toBe("green");
      expect(chosen.shape).toBe(firstShown);
    }
  });

  it("keeps the dialog open with an error when saving returns false or rejects", async () => {
    const onClose = vi.fn();
    const onSave = vi.fn().mockRejectedValueOnce(new Error("network down"));
    render(() => (
      <BotPictureDialog
        name="Scout"
        initial={{ engine: "grokbot", shape: "blob", gaze: "up", colour: "violet" }}
        onClose={onClose}
        onSave={onSave}
      />
    ));

    const dialog = () => document.querySelector<HTMLElement>(".bpe-dialog");
    await waitFor(() =>
      expect(
        dialog()?.querySelector<HTMLButtonElement>('[data-colour-swatch][aria-label="Green"]'),
      ).toBeTruthy(),
    );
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
    expect(onSave).toHaveBeenCalledWith({
      engine: "grokbot",
      shape: "blob",
      gaze: "up",
      colour: "green",
    });
    expect(onClose).not.toHaveBeenCalled();
    // Dialog must unlock cleanly after rejection so the User can retry or cancel.
    expect(buttonByText("Cancel")?.disabled).toBe(false);
    expect(buttonByText("Save")?.disabled).toBe(false);
  });

  it("re-announces consecutive shuffles and clears stale status on external picture changes", async () => {
    const [picture, setPicture] = createSignal<BotPicture>({
      engine: "grokbot",
      shape: "blob",
      gaze: "up",
      colour: "violet",
    });

    const view = render(() => (
      <BotPictureEditor
        name="Scout"
        picture={picture()}
        showPreview
        onChange={(next) => setPicture(next)}
      />
    ));

    const status = view.container.querySelector('[role="status"]');
    const shuffleButton = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "Shuffle" }),
    );
    if (!status) throw new Error("missing status");

    expect(status.textContent).toBe("Violet · Look up");

    flush(() => fireEvent.click(shuffleButton));
    expect(status.textContent).toBe("Violet · Look updated");
    const firstTextNode = status.firstChild;

    // A second consecutive shuffle replaces the live-region child node so screen
    // readers re-announce even when the localized text is identical.
    flush(() => fireEvent.click(shuffleButton));
    expect(status.textContent).toBe("Violet · Look updated");
    expect(status.firstChild).not.toBe(firstTextNode);

    // An external colour change (e.g. typing a Bot name in New Bot) clears the
    // stale shuffle announcement immediately.
    const current = picture();
    if (current.engine !== "grokbot") throw new Error("expected grokbot");
    flush(() => setPicture({ ...current, colour: "green" }));
    expect(status.textContent).toContain("Green");
    flush(() => setPicture({ ...current, colour: "red" }));
    expect(status.textContent).toContain("Red");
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

  it("isolates a failing lazy engine Controls chunk and recovers when switching series", async () => {
    const baseEngine = AVATAR_ENGINES.find((entry) => entry.id === "gummy");
    const healthyEngine = AVATAR_ENGINES.find((entry) => entry.id === "grokbot");
    if (!baseEngine || !healthyEngine) throw new Error("expected gummy and grokbot engines");
    const brokenEngine = {
      ...baseEngine,
      Controls: () => {
        throw new Error("chunk load failed");
      },
    };
    const [picture, setPicture] = createSignal<BotPicture>({ engine: "gummy", material: "amber" });
    const view = render(() => (
      <BotPictureEditor
        name="Scout"
        picture={picture()}
        engines={[brokenEngine, healthyEngine]}
        onChange={(next) => setPicture(next)}
      />
    ));

    // The broken engine's Controls failure stays inside the inline FaultBoundary,
    // leaving the series buttons interactive.
    expect(view.getByRole("alert")).toBeTruthy();
    const grokButton = view.container.querySelector<HTMLButtonElement>(
      '[data-avatar-series="grokbot"]',
    );
    if (!grokButton) throw new Error("missing grokbot series button");
    flush(() => fireEvent.click(grokButton));

    await waitFor(() => expect(picture().engine).toBe("grokbot"));
    await waitFor(() =>
      expect(view.container.querySelectorAll("[data-grokbot-shape-option]").length).toBeGreaterThan(
        0,
      ),
    );
    expect(view.queryByRole("alert")).toBeNull();
  });
});
