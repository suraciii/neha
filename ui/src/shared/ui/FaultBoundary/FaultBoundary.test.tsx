import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { Loading, lazy } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import FaultBoundary from "./FaultBoundary";

afterEach(() => {
  cleanup();
});

describe("FaultBoundary", () => {
  it("omits Close when onClose is absent and lets Retry recover a failing lazy chunk", async () => {
    let fail = true;
    const RecoverableChunk = lazy(() => {
      if (fail) return Promise.reject(new Error("chunk failed"));
      return Promise.resolve({
        default: () => <p>Recovered route</p>,
      });
    });

    render(() => (
      <FaultBoundary>
        <Loading fallback={<p>Loading</p>}>
          <RecoverableChunk />
        </Loading>
      </FaultBoundary>
    ));

    await screen.findByRole("alert");
    expect(screen.getByText(/This part could not be shown/)).toBeTruthy();
    expect(screen.queryByRole("button", { name: "Close" })).toBeNull();

    fail = false;
    fireEvent.click(screen.getByRole("button", { name: "Retry" }));
    await screen.findByText("Recovered route");
  });

  it("renders a modal alertdialog fallback and invokes onClose when dismissed", async () => {
    const onClose = vi.fn();
    const BrokenModal = lazy(() => Promise.reject(new Error("modal chunk failed")));

    render(() => (
      <FaultBoundary modal onClose={onClose}>
        <Loading fallback={null}>
          <BrokenModal />
        </Loading>
      </FaultBoundary>
    ));

    await screen.findByRole("alertdialog");
    expect(screen.getByText(/This part could not be shown/)).toBeTruthy();
    expect(screen.getByRole("button", { name: "Retry" })).toBeTruthy();

    const closeButton = screen.getAllByRole("button", { name: "Close" })[0];
    expect(closeButton).toBeDefined();
    if (closeButton) fireEvent.click(closeButton);
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("shows Close in inline mode when onClose is provided and resets after closing", async () => {
    let broken = true;
    const onClose = vi.fn(() => {
      broken = false;
    });
    function Surface() {
      if (broken) throw new Error("pane failed");
      return <p>Closed back to neutral surface</p>;
    }

    render(() => (
      <FaultBoundary onClose={onClose}>
        <Surface />
      </FaultBoundary>
    ));

    await screen.findByRole("alert");
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    await screen.findByText("Closed back to neutral surface");
  });
});
