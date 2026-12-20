import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import { closeShortcutLayer } from "@/shared/lib/interaction";
import VendorPicker from "./VendorPicker";

afterEach(() => {
  closeShortcutLayer();
  cleanup();
  document.body.replaceChildren();
});

describe("VendorPicker", () => {
  const options = [
    { value: "openai", label: "OpenAI", meta: "12/46" },
    { value: "anthropic", label: "Anthropic", meta: "8/18" },
    { value: "deepseek", label: "DeepSeek", meta: "4/4" },
  ];

  it("focuses the search field on open, filters vendors, and restores focus on selection and Escape", async () => {
    const [value, setValue] = createSignal("");
    const view = render(() => (
      <VendorPicker
        name="vendor"
        ariaLabel="Provider"
        emptyLabel="None"
        options={options}
        value={value()}
        onChange={setValue}
      />
    ));

    const trigger = view.getByRole("button", { name: "Provider" });
    expect(trigger.textContent).toContain("None");

    flush(() => fireEvent.click(trigger));
    const search = await waitFor(() => {
      const input = document.querySelector<HTMLInputElement>('input[role="combobox"]');
      if (!input) throw new Error("missing search input");
      return input;
    });
    await waitFor(() => expect(document.activeElement).toBe(search));
    expect(search.getAttribute("aria-label")).toBeTruthy();

    // Escape closes the popover and returns focus to the trigger.
    flush(() => closeShortcutLayer());
    await waitFor(() => expect(document.querySelector(".combobox__popover")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));

    // Reopen, filter to one match, and confirm with Enter.
    flush(() => fireEvent.click(trigger));
    const reopenedSearch = await waitFor(() => {
      const input = document.querySelector<HTMLInputElement>('input[role="combobox"]');
      if (!input) throw new Error("missing search input");
      return input;
    });
    flush(() => fireEvent.input(reopenedSearch, { target: { value: "anth" } }));
    const visible = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="option"]'));
    expect(visible.map((item) => item.textContent)).toEqual(["Anthropic8/18"]);

    flush(() => fireEvent.keyDown(reopenedSearch, { key: "Enter" }));
    expect(value()).toBe("anthropic");
    expect(trigger.textContent).toContain("Anthropic");
    expect(view.container.querySelector<HTMLInputElement>('input[name="vendor"]')?.value).toBe(
      "anthropic",
    );
    await waitFor(() => expect(document.activeElement).toBe(trigger));

    // The highlighted option moves virtually with the arrow keys and Enter
    // chooses it; the empty choice resets the selection.
    flush(() => fireEvent.click(trigger));
    const searchAgain = await waitFor(() => {
      const input = document.querySelector<HTMLInputElement>('input[role="combobox"]');
      if (!input) throw new Error("missing search input");
      return input;
    });
    flush(() => fireEvent.keyDown(searchAgain, { key: "End" }));
    expect(searchAgain.getAttribute("aria-activedescendant")).toBe(
      document.querySelectorAll<HTMLButtonElement>('[role="option"]')[3]?.id,
    );
    flush(() => fireEvent.keyDown(searchAgain, { key: "Enter" }));
    expect(value()).toBe("deepseek");

    flush(() => fireEvent.click(trigger));
    const reopened = await waitFor(() => {
      const input = document.querySelector<HTMLInputElement>('input[role="combobox"]');
      if (!input) throw new Error("missing search input");
      return input;
    });
    flush(() => fireEvent.input(reopened, { target: { value: "None" } }));
    flush(() => fireEvent.keyDown(reopened, { key: "Enter" }));
    expect(value()).toBe("");
    expect(trigger.textContent).toContain("None");
  });

  it("stays closed when disabled and avoids an empty-query no-match banner", () => {
    const view = render(() => (
      <VendorPicker
        ariaLabel="Provider"
        emptyLabel="None"
        options={[]}
        value=""
        disabled
        onChange={() => {}}
      />
    ));
    const trigger = view.getByRole("button", { name: "Provider" }) as HTMLButtonElement;
    expect(trigger.disabled).toBe(true);
    flush(() => fireEvent.click(trigger));
    expect(document.querySelector(".combobox__popover")).toBeNull();
  });

  it("finds a vendor by its Chinese brand alias", async () => {
    const [value, setValue] = createSignal("");
    const view = render(() => (
      <VendorPicker
        name="vendor"
        ariaLabel="Provider"
        emptyLabel="None"
        options={[
          { value: "volcengine", label: "Volcengine Ark" },
          { value: "alibaba-cn", label: "Alibaba (China)" },
        ]}
        value={value()}
        onChange={setValue}
      />
    ));

    flush(() => fireEvent.click(view.getByRole("button", { name: "Provider" })));
    const search = await waitFor(() => {
      const input = document.querySelector<HTMLInputElement>('input[role="combobox"]');
      if (!input) throw new Error("missing search input");
      return input;
    });
    flush(() => fireEvent.input(search, { target: { value: "豆包" } }));
    const matches = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="option"]'));
    expect(matches.map((item) => item.textContent)).toEqual(["Volcengine Ark"]);
    flush(() => fireEvent.keyDown(search, { key: "Enter" }));
    expect(value()).toBe("volcengine");

    flush(() => fireEvent.click(view.getByRole("button", { name: "Provider" })));
    const reopened = await waitFor(() => {
      const input = document.querySelector<HTMLInputElement>('input[role="combobox"]');
      if (!input) throw new Error("missing search input");
      return input;
    });
    flush(() => fireEvent.input(reopened, { target: { value: "千问" } }));
    expect(
      Array.from(document.querySelectorAll<HTMLButtonElement>('[role="option"]')).map(
        (item) => item.textContent,
      ),
    ).toEqual(["Alibaba (China)"]);
  });
});
