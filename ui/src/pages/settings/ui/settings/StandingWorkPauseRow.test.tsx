import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import StandingWorkPauseRow from "./StandingWorkPauseRow";

function renderRow(extra: Partial<Parameters<typeof StandingWorkPauseRow>[0]> = {}) {
  const onStandingWorkPaused = vi.fn(async () => true);
  const view = render(() => (
    <StandingWorkPauseRow
      standingWorkPaused={false}
      loaded={false}
      status="error"
      canManage
      busy={false}
      soloLocal
      onStandingWorkPaused={onStandingWorkPaused}
      {...extra}
    />
  ));
  return { ...view, onStandingWorkPaused };
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("StandingWorkPauseRow", () => {
  it("renders the read failure below the row at full width and retries it", () => {
    const onRefresh = vi.fn(async () => {});
    const view = renderRow({ onRefresh });

    expect(view.getByText("Automations")).toBeTruthy();
    const banner = view.getByText("This could not be read.").closest<HTMLElement>(".banner");
    expect(banner).toBeTruthy();
    // The banner must not live in the row's value column: there it would
    // squeeze the Automations label on a phone.
    expect(banner?.closest(".detail-row__value")).toBeNull();
    expect(view.container.querySelector(".detail-row__value .banner")).toBeNull();
    expect(view.container.querySelector(".check-row + .banner")).toBe(banner);

    const retry = view.getByRole("button", { name: "Try again" });
    expect(retry.closest(".detail-row__value")).toBeNull();
    flush(() => fireEvent.click(retry));
    expect(onRefresh).toHaveBeenCalledOnce();
  });

  it("omits the Retry button when no refresh is supplied", () => {
    const view = renderRow();

    expect(view.getByText("This could not be read.")).toBeTruthy();
    expect(view.queryByRole("button", { name: "Try again" })).toBeNull();
    expect(view.container.querySelector(".banner__retry")).toBeNull();
  });
});
