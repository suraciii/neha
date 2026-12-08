// The textarea is a controlled field: its DOM value follows the bound signal
// even after the User has typed into it, which an uncontrolled child text would
// ignore once the value was dirty.
import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import { Textarea } from "./Field";

afterEach(cleanup);

describe("the textarea field", () => {
  it("replaces typed text when the bound value changes", () => {
    const [value, setValue] = createSignal("first");
    const view = render(() => (
      <Textarea
        ariaLabel="Instructions"
        value={value()}
        onInput={(event) => setValue(event.currentTarget.value)}
      />
    ));
    const area = view.container.querySelector("textarea");
    if (!area) throw new Error("no textarea");
    expect(area.value).toBe("first");

    flush(() => fireEvent.input(area, { target: { value: "typed by hand" } }));
    expect(value()).toBe("typed by hand");
    expect(area.value).toBe("typed by hand");

    // The signal is the authority: a later value replaces the dirty DOM text
    // instead of leaving what the User typed as the field's only content.
    flush(() => setValue("from the signal"));
    expect(area.value).toBe("from the signal");
  });

  it("renders an absent value as empty text with no child text", () => {
    const view = render(() => <Textarea ariaLabel="Notes" />);
    const area = view.container.querySelector("textarea");
    if (!area) throw new Error("no textarea");
    expect(area.value).toBe("");
    expect(area.childNodes).toHaveLength(0);
  });
});
