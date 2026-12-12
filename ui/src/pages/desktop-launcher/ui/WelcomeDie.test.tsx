import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, expect, it, vi } from "vitest";
import { t } from "@/shared/i18n";
import WelcomeDie from "./WelcomeDie";
import { drawWelcomeDie } from "./welcomeDieArt";

vi.mock("./welcomeDieArt", () => ({ drawWelcomeDie: vi.fn() }));

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("repeats rolls, respects pause across the address form and stops with reduced motion", () => {
  vi.useFakeTimers();
  vi.stubGlobal("Path2D", class {});
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(Object.create(null));
  const media = Object.assign(new EventTarget(), { matches: false });
  vi.stubGlobal("matchMedia", () => media);
  const [active, setActive] = createSignal(true);
  const view = render(() => <WelcomeDie active={active()} />);
  const draw = vi.mocked(drawWelcomeDie);
  const expectRest = () => {
    draw.mockClear();
    vi.advanceTimersByTime(5000);
    expect(draw).not.toHaveBeenCalled();
  };

  vi.advanceTimersByTime(5000);
  const landings = draw.mock.calls.filter(([, , , progress]) => progress === 1);
  expect(landings.length).toBeGreaterThanOrEqual(2);
  for (const [, from, to] of landings) expect(to).not.toBe(from);
  flush(() => fireEvent.click(view.getByRole("button", { name: t("desktop.welcome.pause") })));
  flush(() => setActive(false));
  expectRest();
  flush(() => setActive(true));
  expectRest();
  flush(() => fireEvent.click(view.getByRole("button", { name: t("desktop.welcome.resume") })));
  vi.advanceTimersByTime(800);
  expect(draw.mock.calls.some(([, , , progress]) => progress > 0)).toBe(true);
  flush(() => media.dispatchEvent(Object.assign(new Event("change"), { matches: true })));
  expectRest();
  expect(view.queryByRole("button")).toBeNull();
});
