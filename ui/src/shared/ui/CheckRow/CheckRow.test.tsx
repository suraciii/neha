import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import CheckRow from "./CheckRow";

afterEach(cleanup);

describe("CheckRow", () => {
  it("renders the shared switch and its status badge, and reports changes", () => {
    const [checked, setChecked] = createSignal(false);
    const onChange = vi.fn((next: boolean) => setChecked(next));
    const view = render(() => (
      <CheckRow
        label="Run Automations"
        note="Runs scheduled work."
        name="automations_running"
        checked={checked()}
        status="Running"
        showStatus={true}
        onChange={onChange}
      />
    ));
    const input = view.container.querySelector<HTMLInputElement>('input[role="switch"]');
    const badge = view.container.querySelector<HTMLElement>(".badge");
    if (!input || !badge) throw new Error("no switch or status badge");
    expect(input.getAttribute("aria-label")).toBe("Run Automations");
    expect(input.getAttribute("aria-checked")).toBe("false");
    expect(badge.className).toContain("badge--subtle");
    expect(badge.textContent).toBe("Running");

    flush(() => fireEvent.click(input));
    expect(onChange).toHaveBeenCalledWith(true);
    expect(input.getAttribute("aria-checked")).toBe("true");
  });

  it("shows only the status badge when the row is read-only", () => {
    const view = render(() => (
      <CheckRow label="Availability" name="availability" checked={true} status="Paused" />
    ));
    expect(view.container.querySelector('input[role="switch"]')).toBeNull();
    const badge = view.container.querySelector<HTMLElement>(".badge");
    if (!badge) throw new Error("no status badge");
    expect(badge.textContent).toBe("Paused");
    expect(view.container.querySelector(".chip")).toBeNull();
  });

  it("renders the feedback slot after the control", () => {
    const view = render(() => (
      <CheckRow
        label="Automations"
        name="automations"
        checked={true}
        status="Running"
        showStatus={true}
        onChange={() => undefined}
      >
        <span class="feedback-extra">Extra</span>
      </CheckRow>
    ));
    expect(view.container.querySelector(".check-row__feedback")?.textContent).toBe("Extra");
  });
});
