import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, expect, it, vi } from "vitest";
import { t } from "@/shared/i18n";
import WelcomeDie from "./WelcomeDie";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("plays the roll once, replays on click, and falls back to the static die when inactive or reduced-motion", () => {
  const media = Object.assign(new EventTarget(), { matches: false });
  vi.stubGlobal("matchMedia", () => media);
  const [active, setActive] = createSignal(true);
  const view = render(() => <WelcomeDie active={active()} />);
  const image = () => view.container.querySelector("img") as HTMLImageElement;

  expect(image().getAttribute("src")).toBe("/icons/welcome-roll.webp?r=0");
  flush(() => fireEvent.click(view.getByRole("button", { name: t("bots.new.roll") })));
  expect(image().getAttribute("src")).toBe("/icons/welcome-roll.webp?r=1");

  flush(() => setActive(false));
  expect(image().getAttribute("src")).toBe("/icons/welcome-rest.png");
  expect(view.queryByRole("button")).toBeNull();

  flush(() => setActive(true));
  expect(image().getAttribute("src")).toBe("/icons/welcome-roll.webp?r=1");

  flush(() => media.dispatchEvent(Object.assign(new Event("change"), { matches: true })));
  expect(image().getAttribute("src")).toBe("/icons/welcome-rest.png");
  expect(view.queryByRole("button")).toBeNull();
});

it("falls back to the static resting image if the animated asset fails to load", () => {
  const media = Object.assign(new EventTarget(), { matches: false });
  vi.stubGlobal("matchMedia", () => media);
  const view = render(() => <WelcomeDie active={true} />);
  const img = view.container.querySelector("img") as HTMLImageElement;

  expect(img.getAttribute("src")).toBe("/icons/welcome-roll.webp?r=0");
  flush(() => fireEvent.error(img));
  expect(img.getAttribute("src")).toBe("/icons/welcome-rest.png");
  expect(view.queryByRole("button")).toBeNull();
});
