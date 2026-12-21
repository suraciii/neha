import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import HostedComputeCard from "./HostedComputeCard";

beforeEach(() => setLocale("en-US"));
afterEach(cleanup);

describe("HostedComputeCard", () => {
  it("says pausing stops every Hosted Computer including the free tier", async () => {
    const [armed, setArmed] = createSignal(false);
    const onTogglePause = vi.fn(async () => {
      setArmed(true);
    });
    const view = render(() => (
      <HostedComputeCard
        rateMicroUsdPerHour={0}
        paused={false}
        busy={false}
        armedPause={armed()}
        onSaveRate={async () => true}
        onTogglePause={onTogglePause}
        onCancelPause={() => setArmed(false)}
      />
    ));

    fireEvent.click(view.getByRole("button", { name: "Pause Hosted Computers" }));
    await waitFor(() => expect(view.getByRole("button", { name: "Confirm pause" })).toBeTruthy());
    expect(
      view.getByText(
        "Pausing stops every Hosted Computer, including free $0/hr ones. They sleep within 60 seconds; their working directories stay saved.",
      ),
    ).toBeTruthy();
    expect(onTogglePause).toHaveBeenCalledTimes(1);
  });
});
