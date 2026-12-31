import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { Show } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import SwitchRow from "./SwitchRow";

afterEach(cleanup);

describe("SwitchRow", () => {
  it("toggles through the Switch and renders optional status badge and feedback", () => {
    const onChange = vi.fn();
    const view = render(() => (
      <SwitchRow
        label="Desktop notifications"
        note="Notify when a Bot needs you."
        name="notify"
        checked={false}
        status="Off"
        showStatus
        onChange={onChange}
      >
        <span>Saved</span>
      </SwitchRow>
    ));
    const toggle = view.getByRole("switch", { name: "Desktop notifications" }) as HTMLInputElement;
    expect(toggle.checked).toBe(false);
    expect(view.container.querySelector(".badge")?.textContent).toBe("Off");
    expect(view.container.querySelector(".switch-row__feedback")?.textContent).toBe("Saved");

    fireEvent.click(toggle);
    expect(onChange).toHaveBeenCalledWith(true);
  });

  it("renders a read-only status badge without a switch when onChange is omitted", () => {
    const view = render(() => <SwitchRow label="Tools" name="tools" checked={true} status="On" />);
    expect(view.container.querySelector('[role="switch"]')).toBeNull();
    expect(view.container.querySelector(".badge")?.textContent).toBe("On");
  });

  it("omits the feedback track when the children resolve to nothing", () => {
    const view = render(() => (
      <SwitchRow label="Tools" name="tools" checked={false} status="Off" onChange={() => {}}>
        <Show when={false}>
          <span>Hidden</span>
        </Show>
      </SwitchRow>
    ));
    expect(view.container.querySelector('[class~="switch-row__feedback"]')).toBeNull();
    expect(view.container.querySelector('[class~="detail-row__feedback"]')).toBeNull();
  });
});
