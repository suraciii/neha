import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import RosterNewMenu from "./RosterNewMenu";

describe("RosterNewMenu", () => {
  it("reports closed when the trigger is hidden", async () => {
    const [naming, setNaming] = createSignal(false);
    const onOpenChange = vi.fn();
    const view = render(() => (
      <RosterNewMenu
        canCreateBot
        naming={naming()}
        onNewBot={() => {}}
        onOpenChange={onOpenChange}
      />
    ));

    fireEvent.click(view.container.querySelector(".roster__new") as HTMLButtonElement);
    await waitFor(() => expect(onOpenChange).toHaveBeenLastCalledWith(true));

    setNaming(true);
    await waitFor(() => expect(onOpenChange).toHaveBeenLastCalledWith(false));

    view.unmount();
  });
});
