import { describe, expect, it } from "vitest";
import type { BotPicture, BotPictureColour, GummyMaterial } from "@/shared/api";
import {
  BOT_COLOURS,
  BOT_PICTURE_COLOURS,
  botColour,
  botInkColour,
  hashName,
  isBotColour,
  pictureColour,
} from "./botColour";

describe("bot colour derivation", () => {
  it("keeps the catalogue and name hash stable", () => {
    expect(BOT_COLOURS).toEqual([
      "black",
      "blue",
      "brown",
      "cyan",
      "gray",
      "green",
      "magenta",
      "orange",
      "red",
      "violet",
      "yellow",
    ]);
    expect(BOT_PICTURE_COLOURS).toHaveLength(11);
    expect(hashName("Scout")).toBe(hashName("Scout"));
    expect(BOT_COLOURS).toContain(botColour("Scout"));
    expect(isBotColour("green")).toBe(true);
    expect(isBotColour("teal")).toBe(false);
    expect(pictureColour({ engine: "grokbot", shape: "blob", gaze: "up", colour: "green" })).toBe(
      "green",
    );
    expect(pictureColour({ engine: "vermilion" })).toBeNull();
    expect(pictureColour(null)).toBeNull();
  });

  it("derives an ink for every picture kind", () => {
    expect(
      botInkColour({ engine: "grokbot", shape: "blob", gaze: "up", colour: "cyan" }, "Ada"),
    ).toBe("cyan");
    expect(botInkColour({ engine: "cat_ears", cat: "side", colour: "violet" }, "Ada")).toBe(
      "violet",
    );
    expect(botInkColour({ engine: "vermilion" }, "Ada")).toBe("red");

    const gummy: Record<GummyMaterial, BotPictureColour> = {
      raspberry: "red",
      sea_salt: "blue",
      galaxy: "violet",
      lime: "green",
      amber: "orange",
      peach: "yellow",
    };
    for (const [material, ink] of Object.entries(gummy)) {
      expect(botInkColour({ engine: "gummy", material: material as GummyMaterial }, "Ada")).toBe(
        ink,
      );
    }

    const fixedPictures: BotPicture[] = [
      { engine: "cat_coats", cat: "calico" },
      { engine: "cat_coats", cat: "tuxedo" },
      { engine: "cat_coats", cat: "marmalade" },
      { engine: "cat_coats", cat: "siamese" },
      { engine: "cat_coats", cat: "silver" },
      { engine: "cat_coats", cat: "peach" },
      { engine: "cat_coats", cat: "butter" },
      { engine: "cat_coats", cat: "snow" },
      { engine: "pixel_guild", companion: "die", variant: "a" },
      { engine: "pixel_guild", companion: "dragon", variant: "b" },
      { engine: "pixel_guild", companion: "penguin", variant: "a" },
      { engine: "pixel_guild", companion: "botanist", variant: "b" },
    ];
    for (const picture of fixedPictures) {
      expect(BOT_COLOURS).toContain(botInkColour(picture, "Ada"));
    }
    expect(botInkColour({ engine: "pixel_guild", companion: "dragon", variant: "a" }, "Ada")).toBe(
      "red",
    );
  });

  it("falls back to the deterministic name colour when a picture is missing or unknown", () => {
    expect(botInkColour(null, "Scout")).toBe(botColour("Scout"));
    expect(botInkColour(undefined, "Scout")).toBe(botColour("Scout"));
    const unknown = { engine: "future", colour: "green" } as unknown as BotPicture;
    expect(botInkColour(unknown, "Scout")).toBe(botColour("Scout"));
    const malformed = { engine: "gummy", material: "unknown" } as unknown as BotPicture;
    expect(botInkColour(malformed, "Scout")).toBe(botColour("Scout"));
  });
});
